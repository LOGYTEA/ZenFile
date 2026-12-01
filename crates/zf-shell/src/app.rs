//! Application state, action reducer, bounded I/O scheduling and persistence.

use egui::{Context, Pos2, Rect, TextureHandle};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::anim;
use crate::backdrop::{Backdrop, BackdropConf, Material};
use crate::coloricons::ColorIconCache;
use crate::monoicons::MonoIconCache;
use zenfile_core::fs_stream::Enumerator;
use zenfile_core::model::*;
use zenfile_core::plugins::{
    Contribution, ExtensionPoint, PluginHost, PluginManifest, PluginRegistry,
    PluginSetting, SettingKind,
};
use crate::ops::{OpKind, OpQueue};
use crate::preview::PreviewCache;
use crate::shortcuts::{Binding, Cmd, Shortcuts};
use crate::theme::{self, Theme};
use crate::tray;
use crate::thumbs::ThumbCache;
use crate::ui::{self, Draw, MenuState, PressState};

/// Opt-in per-frame trace of the menu-close state machine. Set
/// `ZF_MENU_TRACE=1` and read `%TEMP%/zf_menu_trace.log` to diagnose any
/// future flash without rebuilding. Zero cost when the variable is absent.
pub(crate) mod menu_trace {
    use egui::Pos2;
    use std::io::Write as _;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zenfile_core::model::MenuId;

    static MARKER_ON: AtomicBool = AtomicBool::new(false);
    static LAST_CHECK_MS: AtomicU64 = AtomicU64::new(0);

    fn enabled() -> bool {
        static ENV_ON: OnceLock<bool> = OnceLock::new();
        if *ENV_ON.get_or_init(|| std::env::var_os("ZF_MENU_TRACE").is_some()) {
            return true;
        }
        // No rebuild needed: create %TEMP%/zf_menu_trace.on to trace a live
        // binary, delete it afterwards to stop logging. Throttled to 4 stat
        // calls/sec so the UI thread never pays for a filesystem check.
        let ms = SystemTime::now().duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64).unwrap_or(0);
        let last = LAST_CHECK_MS.load(Ordering::Relaxed);
        if ms.saturating_sub(last) >= 250 {
            LAST_CHECK_MS.store(ms, Ordering::Relaxed);
            MARKER_ON.store(std::env::temp_dir().join("zf_menu_trace.on").exists(),
                            Ordering::Relaxed);
        }
        MARKER_ON.load(Ordering::Relaxed)
    }

    fn log(line: String) {
        if !enabled() { return; }
        let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true).append(true)
            .open(std::env::temp_dir().join("zf_menu_trace.log")) else { return; };
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() % 1_000_000).unwrap_or(0);
        let _ = writeln!(f, "{ms:06} {line}");
    }

    pub fn frame_start(menu: Option<(MenuId, Pos2)>, epoch: u64, alpha: f32) {
        log(format!("BEGIN menu={menu:?} epoch={epoch} alpha={alpha:.3}"));
    }

    pub fn frame_end(before: Option<(MenuId, Pos2)>, after: Option<(MenuId, Pos2)>,
                     epoch: u64, alpha: f32, refused: u64) {
        log(format!("END   before={before:?} after={after:?} epoch={epoch} \
                    alpha={alpha:.3} refused={refused}"));
    }

    /// Records every menu LAYER the UI actually creates. Combined with
    /// `frame_start`, this proves that no menu is painted after the fade:
    /// unless a `PAINT` line exists, no `Area` was built that frame.
    pub fn paint(kind: &str, menu: MenuId, alpha: f32) {
        log(format!("PAINT kind={kind} menu={menu:?} alpha={alpha:.3}"));
    }
}

/// Opt-in hot-window handoff trace. Set `ZF_HOT_TRACE=1` and read
/// `%TEMP%/zenfile-hot-trace.log`. The disabled path performs only one atomic
/// load and does not allocate, touch the filesystem, or read the clock.
fn hot_trace<F>(stage: &str, detail: F)
where
    F: FnOnce() -> String,
{
    static TRACE_PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let Some(path) = TRACE_PATH.get_or_init(|| {
        std::env::var_os("ZF_HOT_TRACE").map(|_| std::env::temp_dir().join("zenfile-hot-trace.log"))
    }) else {
        return;
    };
    use std::io::Write as _;
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let millis = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let _ = writeln!(
        file,
        "{millis} pid={} thread={:?} {stage} {}",
        std::process::id(),
        std::thread::current().name().unwrap_or("<unnamed>"),
        detail(),
    );
}

#[derive(Clone, Copy, Debug)]
pub struct UiConfig {
    /// All pane order / visibility / width state lives in one persisted struct,
    /// so the settings editor, shortcuts and the shell can never drift apart.
    pub layout: LayoutConfig,
    /// 文件列表列顺序 / 可见性；与布局编辑器无关，独立持久化。
    pub columns: ColumnConfig,
    /// 列布局修改范围：0 = 当前目录（默认），1 = 全局。
    pub column_scope: u8,
    /// Manual view zoom driven by the status-bar slider (0.7 .. 2.0).
    pub zoom: f32,
    /// Whether the "This PC" node in the navigation pane shows its drives.
    pub pc_expanded: bool,
    /// 导航窗格「收藏」分区是否展开（收拢时只留标题行）。
    pub fav_expanded: bool,
    /// Start with the window hidden (background-resident).
    pub silent_start: bool,
    /// Registered in HKCU Run.
    pub autostart: bool,
    /// Backdrop material ids (Material::as_u8) for popup menus and the shell.
    pub menu_material: u8,
    pub window_material: u8,
    /// Dark veil over a custom background, 0.15 .. 0.9. The path itself lives
    /// on App because UiConfig must stay Copy.
    pub background_dim: f32,
    /// 预览触发键（`previewkey` 里的编码，0 = 未设置）。
    pub preview_key: u8,
    /// 悬停预览开关与停留时长（毫秒）。
    pub hover_preview: bool,
    pub hover_delay_ms: u16,
    /// 文件列表第二次单击进入重命名前的判定时长（毫秒）。
    pub rename_click_ms: u16,
    /// 系统文件对话框的接管方式：0 = 不接管，1 = 部分接管（下方伴随栏），
    /// 2 = 完全接管（装全局钩子，走软件自己的文件框）。
    pub dialog_mode: u8,
    /// 在工具条里选中文件后是否直接确认对话框。
    pub dialog_bar_confirm: bool,
    /// 删除时优先直接写入回收站（本地 NTFS 的 `$I`/`$R`），绕过逐文件扫描。
    /// 任何前提不满足都会自动回退到系统引擎，所以默认开启。
    pub fast_recycle: bool,
    /// 菜单材质实现方式：0 = 系统 DWM 背板（菜单静态磨砂 + 窗口背后由系统
    /// 实时模糊）；1 = 自研（主窗口不透明自绘 + 菜单回读本帧下层做实时模糊，
    /// 完全不用系统背板）。
    pub menu_backdrop: u8,
    /// 菜单渲染方式：0 = 整合（主窗口内）；1 = 独立窗口（可画出主窗口，不抢焦点）。
    pub menu_window: u8,
    /// 「新建」菜单最大高度占屏幕高度的百分比（35..85）。
    pub menu_max_height: u8,
    /// 「接管文件夹打开」用哪条路径：0 关闭 / 1 默认动词 / 2 open 动词 /
    /// 3 代理监视。它决定 mask 的 bit0 与第 8-9 位，是这组开关的唯一真相。
    pub folder_open_mode: u8,
    pub restore_up_scroll: bool,
    pub restore_up_selection: bool,
    pub visual_hidden: bool,
    pub visual_system: bool,
    pub visual_ntfs: bool,
    /// 文件操作窗「全程曲线」的启用位与配色。模型与取值见 `opchart.rs`：
    /// 这里只搬运配置，绘制与设置页共用同一份定义，两边不可能漂移。
    pub op_chart: crate::opchart::OpChartCfg,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            layout: LayoutConfig::default(),
            columns: ColumnConfig::default(),
            column_scope: 0,
            zoom: 1.0, pc_expanded: true, fav_expanded: true,
            // 进程常驻后台：关闭窗口只是隐藏，再次启动 exe 会唤醒同一份实例。
            silent_start: false, autostart: false,
            menu_material: 0, window_material: 0, background_dim: 0.55,
            preview_key: 1, // 空格
            hover_preview: true,
            hover_delay_ms: 600,
            rename_click_ms: system_double_click_ms(),
            dialog_mode: 1,
            dialog_bar_confirm: false,
            fast_recycle: true,
            menu_backdrop: 0,
            menu_window: 0,
            menu_max_height: 55,
            folder_open_mode: 0,
            restore_up_scroll: true,
            restore_up_selection: true,
            visual_hidden: true,
            visual_system: true,
            visual_ntfs: true,
            op_chart: crate::opchart::OpChartCfg::default(),
        }
    }
}

/// 「已删除文件恢复」插件返回的一行扫描结果。
#[derive(Clone, Debug, serde::Deserialize)]
pub struct RecoveryRow {
    pub id: String,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub deleted: i64,
    pub recoverable: bool,
    #[serde(default)]
    pub reason: String,
}

/// 插件页里那块恢复面板的可变状态；全部由 App 持有，UI 只读绘制。
#[derive(Clone, Debug)]
pub struct RecoveryUi {
    pub drive: char,
    pub scanning: bool,
    pub rows: Vec<RecoveryRow>,
    pub scanned: u64,
    pub truncated: bool,
    pub error: String,
    pub notice: String,
    pub dest: String,
}

impl Default for RecoveryUi {
    fn default() -> Self {
        Self {
            drive: 'C', scanning: false, rows: Vec::new(), scanned: 0,
            truncated: false, error: String::new(), notice: String::new(),
            dest: String::new(),
        }
    }
}

/// 「编辑新建菜单」的会话状态。列表顺序即菜单顺序；`editing` 是正在改名的
/// 行（下标 + 输入缓冲），`adding` 打开候选类型面板。
#[derive(Clone, Debug, Default)]
pub struct NewMenuEditor {
    pub items: Vec<crate::newitem::MenuEntry>,
    pub editing: Option<(usize, String)>,
    /// 右侧「添加类型」面板是否打开。
    pub adding: bool,
    /// 删除 / 恢复默认这类会一次丢掉多项的操作，需要二次确认。
    pub confirm_reset: bool,
    /// 正在被拖动的格子下标（网格内重排 / 拖到「删除」栏的实时状态）。
    pub drag: Option<usize>,
    /// 当前指针压在的落点下标：拖动全程网格不动，只有这里是「松手会落到
    /// 哪一格」，松手才真正换位。
    pub drag_target: Option<usize>,
    /// 上一帧每个格子的槽位，实时挤位按它算「让开一格」的距离。
    pub drag_slots: Vec<(usize, egui::Rect)>,
    /// 抓取偏移：按下点相对格子左上角的位置，拖动时让格子跟手。
    pub grab: egui::Vec2,
    /// 打开编辑时的快照，「取消」整份还原。
    pub backup: Vec<crate::newitem::MenuEntry>,
    /// 从右侧面板拖出的类型 key。有值时按指针位置实时插入左侧网格。
    pub pick_drag: Option<String>,
    /// 抓取偏移：让拖出来的格子跟手，而不是跳到指针中心。
    pub pick_grab: egui::Vec2,
    /// 指针当前压在左侧网格的哪一格（落点框）；松手才真正插入。
    pub pick_target: Option<usize>,
    /// 上面那次临时插入落在 `items` 的下标；拖到网格外松手就撤回。
    pub pick_at: Option<usize>,
    /// 「添加」打开次数，只用于让右侧面板每次都重播入场动画。
    pub pick_epoch: u32,
    /// 上一帧每个格子的「条目下标 + 槽位左上角」。只有下标变了才播放滑动
    /// 动画；滚动不改下标，所以滚动时格子不会各追各的。
    pub prev: std::collections::HashMap<String, (usize, egui::Pos2)>,
}

#[derive(Clone, Debug, Default)]
pub struct Clipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

/// 冷启动预载窗要用的配色：状态文件是唯一在窗口创建前就能读到的来源。
pub fn persisted_dark(persisted: &Persisted) -> bool {
    persisted.dark
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub(crate) struct Persisted {
    dark: bool,
    #[serde(default = "default_true")]
    show_nav: bool,
    #[serde(default = "default_true")]
    show_preview: bool,
    view_mode: String,
    sort: String,
    desc: bool,
    #[serde(default = "default_zoom")]
    zoom: f32,
    /// Set once the legacy 70% default has been migrated to 100%.
    #[serde(default)]
    zoom_migrated: bool,
    /// 旧版本把「关闭即隐藏」的开关记在配置文件里，现已固定为常驻，这里记一次纠正。
    #[serde(default)]
    close_tray_migrated: bool,
    /// 地址栏下拉是否列出系统属性文件夹，跟随设置页开关持久化。
    #[serde(default)]
    show_system: bool,
    /// 系统集成：接管位、扩展名分组、图标范围（HKCU）。
    #[serde(default)]
    shell_mask: u32,
    #[serde(default)]
    shell_assoc: u32,
    #[serde(default)]
    shell_icons: u8,
    #[serde(default = "default_true")]
    pc_expanded: bool,
    #[serde(default = "default_true")]
    fav_expanded: bool,
    #[serde(default)]
    paths: Vec<String>,
    /// `(command id, canonical chord)` overrides; empty chord = unassigned.
    #[serde(default)]
    shortcuts: Vec<(String, String)>,
    /// 「新建」菜单条目；None = 从未编辑过，用默认列表（空 Vec 表示用户
    /// 真的把菜单清空了，不能再回退默认）。
    #[serde(default)]
    new_menu: Option<Vec<crate::newitem::MenuEntry>>,
    /// 「新建」按钮主区点一下要建的类型（`newitem` 的 key）。`None` = 用户
    /// 没设过，主区新建空白文件。
    #[serde(default)]
    default_new: Option<String>,
    /// `None` in state files written before the layout editor existed; the
    /// two legacy toggles are then honoured as a migration path.
    #[serde(default)]
    layout: Option<LayoutConfig>,
    /// `None` in state files written before column headers were configurable.
    #[serde(default)]
    columns: Option<ColumnConfig>,
    /// 列布局修改范围：0 = 当前目录，1 = 全局。
    #[serde(default)]
    column_scope: u8,
    /// 按目录覆盖的列布局；未列出的目录继承全局 `columns`。
    #[serde(default)]
    directory_columns: BTreeMap<String, ColumnConfig>,
    #[serde(default)]
    silent_start: bool,
    #[serde(default)]
    autostart: bool,
    /// "new" | "last" | "ask"
    #[serde(default = "default_startup")]
    startup_mode: String,
    /// Files pinned in the navigation-pane staging station.
    #[serde(default)]
    staging: Vec<String>,
    /// 导航窗格「收藏」里的文件 / 文件夹（顺序即显示顺序）。
    #[serde(default)]
    favorites: Vec<String>,
    /// 右键菜单自定义（各菜单的顺序 + 显隐）。缺省 = 全显示、默认顺序。
    #[serde(default)]
    menu_cfg: crate::contextmenu::MenuCustom,
    /// True when the right-hand staging flyout is open. Reads the old
    /// `stage_expanded` key so existing state.json files keep their value.
    #[serde(default, alias = "stage_expanded")]
    stage_panel_open: bool,
    /// Last outer window rect in egui points: x, y, width, height.
    #[serde(default)]
    window: Option<[f32; 4]>,
    /// 上次是否最大化；托管启动 / 重启都要继承。
    #[serde(default)]
    maximized: bool,
    /// Backdrop materials and custom background (see `backdrop.rs`).
    #[serde(default)]
    menu_material: u8,
    #[serde(default)]
    window_material: u8,
    #[serde(default)]
    background: Option<String>,
    #[serde(default = "default_dim")]
    background_dim: f32,
    /// 插件设置覆盖值，键为 "plugin_id/setting_key"。
    #[serde(default)]
    plugin_settings: HashMap<String, String>,
    /// 插件页的最近一次操作结果（成功与否 + 文本），仅用于反馈。
    #[serde(default)]
    archive_status: Option<(bool, String)>,
    /// 扩展名 -> 用户在「打开方式」里指定的默认应用。
    #[serde(default)]
    default_apps: Vec<(String, String)>,
    /// 被用户禁用 / 卸载的插件 id（内置插件卸载后可恢复）。
    #[serde(default)]
    plugin_disabled: Vec<String>,
    #[serde(default)]
    plugin_uninstalled: Vec<String>,
    /// 文件操作默认策略与自定义线程数（上限由运行时按 CPU/并发自动钳制）。
    #[serde(default = "default_copy_policy")]
    copy_policy: zenfile_core::model::CopyPolicy,
    #[serde(default = "default_copy_threads")]
    copy_threads: usize,
    /// 预览触发键（previewkey 编码）与悬停预览设置。
    #[serde(default = "default_preview_key")]
    preview_key: u8,
    #[serde(default = "default_hover_preview")]
    hover_preview: bool,
    #[serde(default = "default_hover_delay")]
    hover_delay_ms: u16,
    #[serde(default = "default_rename_click_ms")]
    rename_click_ms: u16,
    /// 旧版本只有一个开关 `dialog_bar`：没有 `picker_mode` 时按它迁移。
    #[serde(default)]
    dialog_bar: Option<bool>,
    #[serde(default)]
    dialog_mode: Option<u8>,
    /// 「完全接管 → 注入应用」里登记的文件夹。
    #[serde(default)]
    inject_dirs: Vec<String>,
    #[serde(default)]
    dialog_bar_confirm: bool,
    /// 快速回收站（直接写 `$I`/`$R`）；缺省开启以匹配旧安装的行为。
    #[serde(default = "default_true")]
    fast_recycle: bool,
    #[serde(default)]
    menu_backdrop: u8,
    /// 菜单渲染方式：0=整合（默认），1=独立窗口。缺省整合（与现状一致）。
    #[serde(default)]
    menu_window: u8,
    /// 「新建」菜单最大高度百分比；0 是旧配置，归一化时补默认值。
    #[serde(default)]
    menu_max_height: u8,
    /// 「接管文件夹打开」的实现路径：0 关闭（默认）/ 1 默认动词 / 2 open
    /// 动词 / 3 代理监视。
    #[serde(default)]
    folder_open_mode: u8,
    #[serde(default = "default_true")]
    restore_up_scroll: bool,
    #[serde(default = "default_true")]
    restore_up_selection: bool,
    #[serde(default = "default_true")]
    visual_hidden: bool,
    #[serde(default = "default_true")]
    visual_system: bool,
    #[serde(default = "default_true")]
    visual_ntfs: bool,
    /// 文件操作窗「全程曲线」的启用位（`Series::bit` 的或）与六个调色板槽位。
    /// 旧状态文件没有这两个字段，反序列化得到 0 / 全 0，由
    /// `initialized_persisted_snapshot` 统一归一化成默认配置。
    #[serde(default)]
    op_chart_active: u8,
    #[serde(default)]
    op_chart_colors: [u8; crate::opchart::SERIES_COUNT],
}

fn default_preview_key() -> u8 { 1 }
fn default_hover_preview() -> bool { true }
fn default_hover_delay() -> u16 { 600 }
fn default_on() -> bool { true }

fn clamp_rename_click_ms(ms: u16) -> u16 { ms.clamp(200, 2000) }

#[cfg(windows)]
fn system_double_click_ms() -> u16 {
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    clamp_rename_click_ms(ms.min(u16::MAX as u32) as u16)
}

#[cfg(not(windows))]
fn system_double_click_ms() -> u16 { 500 }

fn default_rename_click_ms() -> u16 { system_double_click_ms() }

/// 导航窗格「收藏」最多保留的条目数。
pub const FAVORITE_CAP: usize = 24;

fn default_dim() -> f32 { 0.55 }
fn default_copy_policy() -> zenfile_core::model::CopyPolicy { zenfile_core::model::CopyPolicy::Auto }
fn default_copy_threads() -> usize { 2 }

/// 插件主题色设置接受 `#RRGGBB` 或 `RRGGBB`。
fn parse_theme_color(s: &str) -> Option<egui::Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some(egui::Color32::from_rgb(
        u8::from_str_radix(&s[0..2], 16).ok()?,
        u8::from_str_radix(&s[2..4], 16).ok()?,
        u8::from_str_radix(&s[4..6], 16).ok()?,
    ))
}

/// 解析插件 DLL 返回的清单 JSON。DLL 侧是手工拼的字符串，所以这里逐字段
/// 容错读取，任何字段缺失都退回默认值，绝不让插件数据阻断启动。
fn parse_manifests(json: &str) -> Vec<PluginManifest> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(arr) = v.as_array() else { return Vec::new() };
    arr.iter().map(|o| {
        let s = |k: &str| o.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
        let settings: Vec<PluginSetting> = o.get("settings")
            .and_then(|x| x.as_array()).map(|a| a.iter().map(|so| {
                let ss = |k: &str| so.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
                let options = so.get("options").and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                PluginSetting {
                    key: ss("key"), label: ss("label"),
                    kind: SettingKind::parse(&ss("kind")), value: ss("value"),
                    options, hint: ss("hint"),
                }
            }).collect()).unwrap_or_default();
        PluginManifest {
            id: s("id"), name: s("name"), version: s("version"),
            description: s("description"),
            builtin: o.get("builtin").and_then(|x| x.as_bool()).unwrap_or(false),
            removable: o.get("removable").and_then(|x| x.as_bool()).unwrap_or(true),
            enabled: o.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
            settings,
        }
    }).collect()
}

fn parse_contributions(json: &str) -> Vec<Contribution> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(arr) = v.as_array() else { return Vec::new() };
    arr.iter().filter_map(|o| {
        let s = |k: &str| o.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned();
        Some(Contribution {
            plugin_id: s("plugin_id"),
            point: ExtensionPoint::parse_key(&s("point"))?,
            id: s("id"), label: s("label"),
            enabled: o.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
            priority: o.get("priority").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
            payload: s("payload"),
        })
    }).collect()
}

/// 把插件设置整理成压缩包后端认识的选项 JSON。
fn archive_options(reg: &PluginRegistry, delete_after: bool) -> String {
    let get = |k: &str| reg.setting("zenfile.archive", k)
        .unwrap_or_else(|| "0".to_owned());
    let level: u8 = get("compression_level").parse().unwrap_or(5).min(9);
    let password = get("password").replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "{{\"delete_after\":{},\"overwrite\":{},\"level\":{},\"password\":\"{}\"}}",
        if delete_after { "true" } else { "false" },
        if get("overwrite").parse::<u8>().unwrap_or(0) != 0 || get("overwrite") == "true" {
            "true"
        } else { "false" },
        level, password,
    )
}

/// 阅读器当前文档（解码结果 + 预解析的 Markdown 块），由 UI 只读绘制。
#[derive(Clone, Debug)]
pub struct ReaderDoc {
    pub path: PathBuf,
    pub enc: String,
    pub text: String,
    pub kind: String,
    pub blocks: Vec<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveState { Idle, Pending, Saved, Failed }

/// 编辑态缓冲。UI 通过 `Draw::reader_edit` 直接持有可变引用打字，
/// App 在停止输入 400ms 后按原编码写回（实时保存）。
#[derive(Clone, Debug)]
pub struct ReaderEdit {
    pub path: PathBuf,
    pub text: String,
    pub enc: String,
    pub dirty: bool,
    pub changed: Instant,
    pub state: SaveState,
    pub saved_at: Option<Instant>,
    pub error: String,
    /// 当前选区的 char 索引 (起点, 终点)，由编辑器每帧回写。
    pub caret: (usize, usize),
    /// 宿主侧改过选区后，编辑器需要把光标同步回 TextEditState。
    pub sync_caret: bool,
    /// 刚进入编辑态时请求一次键盘焦点。
    pub focus_pending: bool,
}

impl ReaderEdit {
    fn new(doc: &ReaderDoc) -> ReaderEdit {
        ReaderEdit {
            path: doc.path.clone(), text: doc.text.clone(), enc: doc.enc.clone(),
            dirty: false, changed: Instant::now(), state: SaveState::Idle,
            saved_at: None, error: String::new(), caret: (0, 0),
            sync_caret: false, focus_pending: true,
        }
    }

    /// 替换选区并插入文本；返回新的光标 char 索引。
    fn insert(&mut self, text: &str, caret_after: Option<usize>) {
        let (a, b) = if self.caret.0 <= self.caret.1 {
            (self.caret.0, self.caret.1)
        } else { (self.caret.1, self.caret.0) };
        let chars: Vec<char> = self.text.chars().collect();
        let a = a.min(chars.len());
        let b = b.min(chars.len());
        let mut out: String = chars[..a].iter().collect();
        let at = out.chars().count();
        out.push_str(text);
        out.extend(chars[b..].iter());
        self.text = out;
        let pos = caret_after.unwrap_or(at + text.chars().count());
        self.caret = (pos, pos);
        self.sync_caret = true;
        self.mark_dirty();
    }

    fn wrap(&mut self, before: &str, after: &str) {
        let (a, b) = if self.caret.0 <= self.caret.1 {
            (self.caret.0, self.caret.1)
        } else { (self.caret.1, self.caret.0) };
        let chars: Vec<char> = self.text.chars().collect();
        let a = a.min(chars.len());
        let b = b.min(chars.len());
        let mut out: String = chars[..a].iter().collect();
        out.push_str(before);
        let body_start = out.chars().count();
        out.extend(chars[a..b].iter());
        let body_end = out.chars().count();
        out.push_str(after);
        out.extend(chars[b..].iter());
        self.text = out;
        // 有选区时保持选中，无选区时把光标放到配对符号之间。
        self.caret = if b > a { (body_start, body_end) }
                     else { (body_end, body_end) };
        self.sync_caret = true;
        self.mark_dirty();
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.changed = Instant::now();
        self.state = SaveState::Pending;
    }
}

/// Startup-only preferences, read by `main` before the window is created.
/// Kept separate so the window builder never depends on `App`.
#[derive(Clone, Copy, Default)]
pub struct StartupState {
    pub silent_start: bool,
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
}

pub fn startup_state(persisted: &Persisted) -> StartupState {
    StartupState {
        silent_start: persisted.silent_start,
        window: persisted.window,
        maximized: persisted.maximized,
    }
}

pub(crate) fn startup_tasks_due(
    pending: bool,
    at: Option<Instant>,
    now: Instant,
) -> bool {
    pending && at.map(|deadline| now >= deadline).unwrap_or(false)
}

/// Only a prewarmed window that becomes the main shell needs the deferred
/// shell/index work. Cold starts already start with the work armed, while a
/// detached hot window must remain lightweight.
fn startup_tasks_for_ownership(hot_mode: bool, ownership: HotOwnership) -> bool {
    hot_mode && matches!(ownership, HotOwnership::Main)
}

/// Serialize the handoff merge baseline only for hot starts. Cold starts never
/// use `merge_with_disk`, so capturing the value would be pure overhead on the
/// critical startup path.
fn startup_baseline_for_mode(
    hot_mode: bool,
    capture: impl FnOnce() -> Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    if hot_mode { capture() } else { None }
}

fn default_zoom() -> f32 { 1.0 }
fn default_true() -> bool { true }
fn default_startup() -> String { "new".to_string() }

/// 这些扩展名本身就是「可执行的入口」：快捷方式、程序安装包、协议文件。
/// 双击它们应当直接交给系统执行，而不是弹「选择程序打开」。
///
/// 脚本（.ps1/.vbs/.js…）刻意**不在**此列：它们依赖系统关联，没关��时
/// 直接执行会静默失败，交给打开方式框更符合「有默认才不弹」的规则。
fn is_direct_open_ext(path: &Path) -> bool {
    let ext = path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(),
        "lnk" | "url" | "exe" | "com" | "appref-ms"
        | "msi" | "msix" | "msixbundle" | "appx" | "appxbundle")
}

/// 把收藏项移到最前。返回是否真的移动过。
fn pin_favorite(favs: &mut Vec<PathBuf>, path: &Path) -> bool {
    let Some(i) = favs.iter().position(|p| p == path) else { return false };
    if i == 0 { return false; }
    let p = favs.remove(i);
    favs.insert(0, p);
    true
}

/// 收藏项在区内上移 / 下移一位（越界不动）。返回是否真的移动过。
fn move_favorite(favs: &mut [PathBuf], path: &Path, delta: i32) -> bool {
    let Some(i) = favs.iter().position(|p| p == path) else { return false };
    let j = (i as i32 + delta).clamp(0, favs.len() as i32 - 1) as usize;
    if j == i { return false; }
    favs.swap(i, j);
    true
}

fn spawn_external_open(path: PathBuf) {
    if crate::cloud::path::cloud_namespace_candidate(&path) { return; }
    // ShellExecute can block for tens of milliseconds; keep the UI thread free.
    std::thread::Builder::new()
        .name("zenfile-open".into())
        .stack_size(256 * 1024)
        .spawn(move || { let _ = open::that(&path); })
        .ok();
}

/// 交给 Windows 资源管理器：目录直接进入，文件在所在目录中高亮选中。
///
/// 这里刻意不用 `open::that`——它走文件关联，对文件会交给默认程序，与
/// 「用资源管理器打开」的语义不符。`/select,` 与路径必须作为两个参数传入：
/// 拼成单个字符串时，路径含空格会被 Command 的引号转义规则破坏。
fn open_in_explorer(path: &std::path::Path) {
    if crate::cloud::path::cloud_namespace_candidate(path) { return; }
    let mut cmd = std::process::Command::new("explorer.exe");
    if path.is_dir() {
        cmd.arg(path);
    } else {
        cmd.arg("/select,");
        cmd.arg(path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd.spawn();
}

/// Launch a genuinely separate ZenFile window. A process boundary keeps each
/// window's split tree, caches and enumerators isolated, while sharing the
/// same component DLLs and state file.
/// 标签跨窗口投送的 IPC 目录。多开窗口是独立进程，用一次性文件传递
/// 「请在另一个窗口打开这个路径」，比自建窗口消息钩子更稳。
fn ipc_dir(pid: u32) -> PathBuf {
    std::env::temp_dir().join(crate::edition::IPC_DIR).join(pid.to_string())
}

pub fn ipc_send_tab(pid: u32, path: &std::path::Path) {
    let dir = ipc_dir(pid);
    if std::fs::create_dir_all(&dir).is_err() { return; }
    let name = format!("add-{}-{}.tab", std::process::id(),
                       std::time::SystemTime::now()
                           .duration_since(std::time::UNIX_EPOCH)
                           .unwrap_or_default().as_nanos());
    let _ = std::fs::write(dir.join(name), path.as_os_str().as_encoded_bytes());
}

fn ipc_collect_tabs(pid: u32) -> Vec<PathBuf> {
    let dir = ipc_dir(pid);
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new(); };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("tab") { continue; }
        if let Ok(bytes) = std::fs::read(&p) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !text.is_empty() { out.push(PathBuf::from(text)); }
        }
        let _ = std::fs::remove_file(&p);
    }
    out
}

fn spawn_window(path: &std::path::Path, from: Option<[f32; 4]>) {
    let Some(exe) = std::env::current_exe().ok() else { return; };
    let p = path.to_path_buf();
    // 新窗口落在上一次窗口的右下偏移处，而不是屏幕左上角。
    let pos = from.map(|r| format!("{},{}", r[0] + 32.0, r[1] + 32.0));
    let _ = std::thread::Builder::new()
        .name("zenfile-window".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--detached").arg(p.as_os_str());
            if let Some(v) = pos { cmd.env("ZENFILE_WINDOW_POS", v); }
            let _ = cmd.spawn();
        });
}

fn state_file() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::edition::PRODUCT)
        .join("state.json")
}

/// Read and normalize the persisted document exactly once per process. Both
/// the window builder and `App::new` consume this same snapshot.
pub(crate) fn load_persisted() -> Persisted {
    let persisted = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(fresh_persisted);
    initialized_persisted_snapshot(persisted)
}

fn fresh_persisted() -> Persisted {
    Persisted {
        dark: true,
        show_nav: true,
        show_preview: true,
        pc_expanded: true,
        fav_expanded: true,
        restore_up_scroll: true,
        restore_up_selection: true,
        visual_hidden: true,
        visual_system: true,
        visual_ntfs: true,
        rename_click_ms: system_double_click_ms(),
        ..Default::default()
    }
}

/// 曲线配置归一化。状态文件不可信，四条规则都在修「写坏 / 旧版本」的值：
/// 启用位为 0 或带着不存在的序列位、某个颜色槽越界、六个槽全挤在同一格、
/// 以及「某槽越界后回落到一个已被别的序列占用的槽」造成的撞色。
/// （旧文件缺这两个字段时反序列化就是 0 / 全 0，而界面里 `cycle_color` 会跳过
/// 已占用的槽，正常操作根本做不出全同的配色，所以全同只可能是没配置过。）
fn normalized_op_chart(active: u8,
                       colors: [u8; crate::opchart::SERIES_COUNT])
    -> crate::opchart::OpChartCfg
{
    let mut cfg = crate::opchart::OpChartCfg::default();
    let mask = crate::opchart::Series::ALL.iter().fold(0u8, |m, s| m | s.bit());
    if active != 0 && active & !mask == 0 {
        cfg.active = active;
    }
    if colors.iter().any(|c| *c != colors[0]) {
        let n = crate::opchart::PALETTE.len();
        let mut used = [false; crate::opchart::PALETTE.len()];
        for s in crate::opchart::Series::ALL {
            let raw = colors[s.index()] as usize;
            // 越界槽位回落到「序列自身下标」，指向一个真实存在且基本不撞的颜色。
            let mut slot = if raw < n { raw } else { s.index() % n };
            // 坏值还可能把两个序列指到同一格（越界回落的落点正好被别人占着）。
            // 按 `Series::ALL` 顺序顺延到下一个空槽：6 条曲线、8 格调色板，
            // 空槽一定存在，所以这个循环必然终止。
            while used[slot] {
                slot = (slot + 1) % n;
            }
            used[slot] = true;
            cfg.colors[s.index()] = slot as u8;
        }
    }
    cfg
}

/// Materialize every startup migration/default that affects the persisted
/// document before an App exists. The live App still captures its baseline
/// after full initialization, but keeping this normalization pure makes the
/// legacy-layout/default-fill boundary directly testable.
fn initialized_persisted_snapshot(mut persisted: Persisted) -> Persisted {
    let mut layout = persisted.layout.unwrap_or(LayoutConfig {
        show_nav: persisted.show_nav,
        show_preview: persisted.show_preview,
        blueprint_version: 0,
        ..LayoutConfig::default()
    });
    layout.migrate_legacy();
    persisted.layout = Some(layout.clamped());
    persisted.columns = Some(persisted.columns.unwrap_or_default().clamped());
    // Early builds persisted their implicit 70% zoom default, which then looked
    // like a deliberate user choice on every later start. Profiles that never
    // left that default are snapped to 100% exactly once; the marker makes the
    // migration idempotent so picking 70% afterwards sticks.
    if !persisted.zoom_migrated {
        if persisted.zoom < 0.95 {
            persisted.zoom = 1.0;
        }
        persisted.zoom_migrated = true;
    }
    persisted.zoom = persisted.zoom.clamp(0.7, 2.0);
    // 关闭按钮固定为「隐藏窗口、进程常驻」，不再读配置；这里的迁移标记只保留
    // 一次写入，避免旧状态文件在字段删除后反复触发反序列化默认值。
    if !persisted.close_tray_migrated {
        persisted.close_tray_migrated = true;
    }
    persisted.rename_click_ms = if persisted.rename_click_ms == 0 {
        system_double_click_ms()
    } else {
        clamp_rename_click_ms(persisted.rename_click_ms)
    };
    persisted.dialog_mode = Some(match persisted.dialog_mode {
        Some(mode) => mode.min(3),
        None if persisted.dialog_bar.unwrap_or(true) => 1,
        None => 0,
    });
    persisted.menu_material = Material::from_u8(persisted.menu_material).as_u8();
    persisted.window_material = Material::from_u8(persisted.window_material).as_u8();
    persisted.background_dim = persisted.background_dim.clamp(0.15, 0.9);
    persisted.hover_delay_ms = persisted.hover_delay_ms.clamp(200, 3000);
    persisted.folder_open_mode = persisted.folder_open_mode.min(3);
    // 「新建」最大高度是后加的设置：旧状态文件读到 0 时补默认，不让历史
    // 配置把菜单压成一行；范围在归一化阶段一次夹好，后面只搬运合法值。
    persisted.menu_max_height = if persisted.menu_max_height == 0 {
        55
    } else {
        persisted.menu_max_height.clamp(35, 85)
    };
    // 曲线配置是后加的字段：旧文件缺字段会读成 0 / 全 0。在这里归一化一次，
    // 之后 UiConfig 与 Persisted 之间就只搬运合法值，不必各自再做防御。
    let op_chart = normalized_op_chart(persisted.op_chart_active, persisted.op_chart_colors);
    persisted.op_chart_active = op_chart.active;
    persisted.op_chart_colors = op_chart.colors;
    persisted.view_mode = match persisted.view_mode.as_str() {
        "ExtraLarge" => "ExtraLarge",
        "Large" => "Large",
        "Medium" => "Medium",
        "Small" => "Small",
        "List" => "List",
        "Tiles" => "Tiles",
        "Content" => "Content",
        "Icons" => "Large",
        _ => "Details",
    }
    .to_string();
    persisted.sort = match persisted.sort.as_str() {
        "Modified" => "Modified",
        "Type" => "Type",
        "Size" => "Size",
        _ => "Name",
    }
    .to_string();
    persisted.startup_mode = match persisted.startup_mode.as_str() {
        "last" => "last",
        "ask" => "ask",
        _ => "new",
    }
    .to_string();
    persisted
}

/// MD5 / SHA-1 digests are cached here so re-opening an unchanged file skips
/// the (multi-gigabyte) recompute. Survives restarts by being persisted to
/// disk alongside state.json.
fn hash_cache_file() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::edition::PRODUCT)
        .join("hash_cache.json")
}

static HASH_CACHE_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Write a complete cache document beside its destination and publish it with
/// one rename. Readers therefore see either the previous JSON document or the
/// next one, never a partially written tail. The guard removes the temporary
/// file on every write/rename failure.
fn atomic_write_file(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hash_cache.json".to_string());
    let sequence = HASH_CACHE_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(
        "{file_name}.{}.{sequence}.tmp",
        std::process::id()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let mut cleanup = TempFileGuard(Some(temp.clone()));
    file.write_all(body)?;
    drop(file);
    std::fs::rename(&temp, path)?;
    cleanup.0 = None;
    Ok(())
}

/// Read the persisted hash cache (best-effort; a missing / corrupt file just
/// starts with an empty cache). This performs disk I/O and must stay off the
/// UI thread.
fn read_hash_cache() -> HashMap<PathBuf, HashCacheEntry> {
    std::fs::read_to_string(hash_cache_file())
        .ok()
        .and_then(|s| serde_json::from_str::<HashMap<PathBuf, HashCacheEntry>>(&s).ok())
        .unwrap_or_default()
}

/// Merge a completed background load without replacing entries that were
/// computed or refreshed by the live UI while the disk read was in flight.
fn merge_hash_cache(
    cache: &Arc<Mutex<HashMap<PathBuf, HashCacheEntry>>>,
    loaded: HashMap<PathBuf, HashCacheEntry>,
) {
    let Ok(mut cache) = cache.lock() else { return };
    for (path, entry) in loaded {
        cache.entry(path).or_insert(entry);
    }
}

/// Return an immediately usable empty cache and hydrate it on a worker thread.
fn spawn_hash_cache_load() -> Arc<Mutex<HashMap<PathBuf, HashCacheEntry>>> {
    let cache = Arc::new(Mutex::new(HashMap::new()));
    let worker_cache = Arc::clone(&cache);
    let _ = std::thread::Builder::new()
        .name("zenfile-hash-cache".into())
        .spawn(move || {
            merge_hash_cache(&worker_cache, read_hash_cache());
        });
    cache
}

/// Persist the hash cache. Bounded so a huge selection cannot bloat the file.
fn save_hash_cache(cache: &Arc<Mutex<HashMap<PathBuf, HashCacheEntry>>>) {
    const CAP: usize = 2000;
    let body = if let Ok(mut g) = cache.lock() {
        while g.len() > CAP {
            if let Some(k) = g.keys().next().cloned() { g.remove(&k); }
        }
        serde_json::to_string(&*g).ok()
    } else {
        None
    };
    if let Some(body) = body {
        let _ = atomic_write_file(&hash_cache_file(), body.as_bytes());
    }
}

type FormatJobSlot = Arc<Mutex<Option<(bool, String)>>>;

/// 独立的「格式化」向导窗口状态。
struct FormatState {
    path: PathBuf,
    instance_id: u64,
    fs: String,
    unit: String,
    quick: bool,
    label: String,
    confirming: bool,
    pos: Option<[f32; 2]>,
    /// 后台 format.com 任务；None 表示空闲。
    job: Option<FormatJobSlot>,
    status: Option<(bool, String)>,
}

/// Per-frame snapshot of the format wizard for the UI layer.
#[derive(Clone, Debug)]
pub struct FormatView {
    pub path: PathBuf,
    pub instance_id: u64,
    pub fs: String,
    pub unit: String,
    pub quick: bool,
    pub label: String,
    pub confirming: bool,
    pub running: bool,
    pub status: Option<(bool, String)>,
    pub pos: Option<[f32; 2]>,
    pub current_unit: Option<u32>,
}

/// 已完成的扫描树缓存。重新打开同一目标时直接复用，不必再遍历一次整盘。
/// 内容变更后用户可显式点「重新扫描」，或等待 TTL 自然过期。
#[derive(Clone)]
struct SpaceCacheEntry {
    root: std::sync::Arc<crate::space::SpaceNode>,
    progress: crate::space::ScanProgress,
    at: Instant,
}

/// 缓存有效期：超过后重新打开该目标会触发一次新扫描。
const SPACE_CACHE_TTL: Duration = Duration::from_secs(600);

// ---------------------------------------------------------------------------
// 帧诊断（env-gated：ZF_FRAME_DIAG=1）
// ---------------------------------------------------------------------------
// 正常运行为廉价空操作。开启后收集每帧总耗时与若干阶段耗时，每 240 帧把
// 平均 / 最坏值追加到 `%TEMP%\zenfile-frame-diag.txt`。用于「优化响应速度」
// 时定位真实热点，避免凭猜改代码。
struct FrameDiag {
    on: bool,
    t0: Option<Instant>,
    marks: Vec<(&'static str, f32)>, // 阶段名 -> 距本帧起点的毫秒
    last_mark: Option<Instant>,
}

#[derive(Default)]
struct FrameDiagAcc {
    frames: u32,
    total_ms: f32,
    worst_ms: f32,
    stage_ms: Vec<(&'static str, f32)>, // 累计
    stage_max: Vec<(&'static str, f32)>, // 单帧最大（平均会把偶发尖刺淹没）
}

static FRAME_DIAG_ON: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static FRAME_DIAG_INIT: std::sync::Once = std::sync::Once::new();
/// 跨帧累计器必须进程级；放局部会每帧归零，永远凑不满一个报告窗口。
static FRAME_DIAG_ACC: Mutex<Option<FrameDiagAcc>> = Mutex::new(None);

thread_local! {
    /// UI 子阶段计时用：记录上一次 `diag_stage` 的时刻。UI 与 update 同线程。
    static DIAG_LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// 当前帧的 UI 子阶段耗时（本帧结束后并入全局累计器）。
    static DIAG_UI: std::cell::RefCell<Vec<(&'static str, f32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 供 `ui.rs` 在 `draw_all` 内部标注子阶段（标题栏 / 导航 / 列表 / 状态栏）。
/// 未开启诊断时为一次 TLS 读，可忽略。
pub(crate) fn diag_stage(_stage: &'static str) {
    if !FRAME_DIAG_ON.load(Ordering::Relaxed) { return; }
    let now = Instant::now();
    DIAG_LAST.with(|c| {
        if let Some(prev) = c.get() {
            let dt = now.duration_since(prev).as_secs_f32() * 1000.0;
            DIAG_UI.with(|v| v.borrow_mut().push((_stage, dt)));
        }
        c.set(Some(now));
    });
}

/// `draw_all` 开头重置 UI 子阶段计时起点。
pub(crate) fn diag_ui_begin() {
    if !FRAME_DIAG_ON.load(Ordering::Relaxed) { return; }
    DIAG_LAST.with(|c| c.set(Some(Instant::now())));
    DIAG_UI.with(|v| v.borrow_mut().clear());
}

/// 把本帧 UI 子阶段并入全局累计器（由 `draw_all` 结束处调用）。
fn diag_ui_flush_into(acc: &mut FrameDiagAcc) {
    DIAG_UI.with(|v| {
        for (name, dt) in v.borrow().iter() {
            if let Some(e) = acc.stage_ms.iter_mut().find(|(n, _)| n == name) {
                e.1 += *dt;
            } else {
                acc.stage_ms.push((name, *dt));
            }
            if let Some(m) = acc.stage_max.iter_mut().find(|(n, _)| n == name) {
                if *dt > m.1 { m.1 = *dt; }
            } else {
                acc.stage_max.push((name, *dt));
            }
        }
    });
}

impl FrameDiag {
    fn start() -> Self {
        FRAME_DIAG_INIT.call_once(|| {
            let on = std::env::var("ZF_FRAME_DIAG").ok().as_deref() == Some("1");
            FRAME_DIAG_ON.store(on, Ordering::Relaxed);
            if on {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
                    .open(std::env::temp_dir().join("zenfile-frame-diag.txt")) {
                    let _ = writeln!(f, "=== diag armed (pid {}) ===", std::process::id());
                }
            }
        });
        let on = FRAME_DIAG_ON.load(Ordering::Relaxed);
        if !on {
            return Self { on, t0: None, marks: Vec::new(), last_mark: None };
        }
        let now = Instant::now();
        Self { on, t0: Some(now), marks: Vec::new(), last_mark: Some(now) }
    }

    /// 记录一个阶段的结束时刻（相对上一次 mark 的耗时累加），供热点排序。
    fn mark(&mut self, stage: &'static str) {
        if !self.on { return; }
        let now = Instant::now();
        if let Some(prev) = self.last_mark.replace(now) {
            let dt = now.duration_since(prev).as_secs_f32() * 1000.0;
            self.marks.push((stage, dt));
        }
    }

    fn end(&mut self, tail: &'static str) {
        if !self.on { return; }
        self.mark(tail);
        let total = self.t0.map(|t| t.elapsed().as_secs_f32() * 1000.0).unwrap_or(0.0);
        let mut guard = match FRAME_DIAG_ACC.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let acc = guard.get_or_insert_with(FrameDiagAcc::default);
        acc.frames += 1;
        acc.total_ms += total;
        if total > acc.worst_ms { acc.worst_ms = total; }
        // 先并入 UI 子阶段（来自 ui.rs 的 diag_stage），再并入 app 级阶段。
        diag_ui_flush_into(acc);
        for (name, dt) in &self.marks {
            if let Some(e) = acc.stage_ms.iter_mut().find(|(n, _)| n == name) {
                e.1 += *dt;
            } else {
                acc.stage_ms.push((name, *dt));
            }
            if let Some(m) = acc.stage_max.iter_mut().find(|(n, _)| n == name) {
                if *dt > m.1 { m.1 = *dt; }
            } else {
                acc.stage_max.push((name, *dt));
            }
        }
        if acc.frames >= 30 {
            Self::flush(acc);
            *acc = FrameDiagAcc::default();
        }
    }

    fn flush(acc: &FrameDiagAcc) {
        use std::io::Write;
        let n = acc.frames.max(1) as f32;
        let mut out = String::new();
        out.push_str(&format!(
            "frames={} avg={:.2}ms worst={:.2}ms\n",
            acc.frames, acc.total_ms / n, acc.worst_ms));
        let mut stages = acc.stage_ms.clone();
        stages.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        for (name, sum) in stages {
            let mx = acc.stage_max.iter()
                .find(|(n, _)| *n == name).map(|(_, m)| *m).unwrap_or(0.0);
            out.push_str(&format!("  {:<16} avg={:.2}ms max={:.2}ms\n", name, sum / n, mx));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true)
            .open(std::env::temp_dir().join("zenfile-frame-diag.txt")) {
            let _ = f.write_all(out.as_bytes());
        }
    }
}


/// 主窗口内的通用确认弹窗。目前用于「清空回收站」：两步点击确认容易被
/// 误当成没反应，改成明确的模态卡片（含条目数 / 总大小 / 不可撤销提示）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    RecycleEmpty { leaf: u64 },
    /// 选择「open 动词」接管文件夹前的高风险确认：该模式要改写系统
    /// `Folder\shell\open` 的 COM 委托标记，可能影响「在新标签页中打开」
    /// 等派生动作。用户点「仍要启用」才真正落注册表。
    FolderOpenVerb,
    /// 回收站内选中项的永久删除确认：不可撤销，Enter 即执行。
    RecyclePurge { leaf: u64, n: usize },
    /// 粘贴冲突：目标目录已存在同名项。四选一（替换 / 保留两者 / 跳过 /
    /// 取消），Enter 默认「替换」。
    PasteConflict { leaf: u64, n: usize },
}

/// A self-drawn file browser shown inside the properties viewport. It
/// replaces the Win32 common "Open" dialog so the picker uses ZenFile's own
/// icons, palette and breadcrumbs.
#[derive(Clone, Debug)]
pub struct PickerEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub is_drive: bool,
}

#[derive(Clone, Debug)]
pub struct FilePickerState {
    /// Properties target this picker belongs to.
    pub owner: PathBuf,
    /// Empty path means the "此电脑" root (drives + user folders).
    pub cwd: PathBuf,
    pub crumbs: Vec<(String, PathBuf)>,
    pub entries: Vec<PickerEntry>,
    pub selected: Option<PathBuf>,
    pub filter: bool,
    pub show_all: bool,
    pub error: Option<String>,
    pub gen: u64,
}

impl FilePickerState {
    pub fn new(owner: PathBuf, cwd: PathBuf) -> Self {
        let mut st = Self {
            owner, cwd, crumbs: Vec::new(), entries: Vec::new(),
            selected: None, filter: true, show_all: false,
            error: None, gen: 1,
        };
        st.refresh();
        st
    }

    pub fn at_root(&self) -> bool { self.cwd.as_os_str().is_empty() }

    pub fn refresh(&mut self) {
        let (entries, error) = picker_listing(&self.cwd, self.filter && !self.show_all);
        self.entries = entries;
        self.error = error;
        self.selected = None;
        self.crumbs = picker_crumbs(&self.cwd);
        self.gen = self.gen.wrapping_add(1);
    }
}

const CHECKSUM_EXTS: &[&str] = &[
    "sha256", "sha256sum", "sha1", "md5", "md5sum", "sfv", "sums",
    "digest", "checksum", "txt",
];

fn picker_entry(path: PathBuf, name: String, is_dir: bool, size: u64,
                is_drive: bool) -> PickerEntry {
    PickerEntry { path, name, is_dir, size, is_drive }
}

/// Directory listing for the self-drawn picker. A root listing is drives plus
/// the well-known user folders; everything else is a plain `read_dir`.
fn picker_listing(cwd: &Path, filter: bool) -> (Vec<PickerEntry>, Option<String>) {
    if cwd.as_os_str().is_empty() {
        let mut v = Vec::new();
        for (label, p) in [
            ("桌面", dirs::desktop_dir()),
            ("文档", dirs::document_dir()),
            ("下载", dirs::download_dir()),
            ("主目录", dirs::home_dir()),
        ] {
            if let Some(p) = p.filter(|q| q.is_dir()) {
                v.push(picker_entry(p, label.into(), true, 0, false));
            }
        }
        for c in b'A'..=b'Z' {
            let p = PathBuf::from(format!("{}:\\", c as char));
            if p.is_dir() {
                v.push(picker_entry(p, format!("本地磁盘 ({}:)", c as char), true, 0, true));
            }
        }
        return (v, None);
    }
    let rd = match std::fs::read_dir(cwd) {
        Ok(r) => r,
        Err(e) => return (Vec::new(), Some(format!("无法读取目录：{e}"))),
    };
    let mut dirs_v = Vec::new();
    let mut files_v = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') { continue; }
        let meta = match e.metadata() { Ok(m) => m, Err(_) => continue };
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        if !filter || is_dir {
            let item = picker_entry(path, name, is_dir, size, false);
            if is_dir { dirs_v.push(item); } else { files_v.push(item); }
        } else {
            let ext = e.path().extension()
                .map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if CHECKSUM_EXTS.contains(&ext.as_str()) {
                files_v.push(picker_entry(path, name, false, size, false));
            }
        }
    }
    let key = |x: &PickerEntry| x.name.to_ascii_lowercase();
    dirs_v.sort_by_key(|a| key(a));
    files_v.sort_by_key(|a| key(a));
    dirs_v.extend(files_v);
    (dirs_v, None)
}

fn picker_crumbs(cwd: &Path) -> Vec<(String, PathBuf)> {
    let mut v = vec![("此电脑".into(), PathBuf::new())];
    if cwd.as_os_str().is_empty() { return v; }
    let mut chain: Vec<&Path> = cwd.ancestors().collect();
    chain.reverse();
    for (i, p) in chain.iter().enumerate() {
        let label = if i == 0 {
            p.to_string_lossy().into_owned()
        } else {
            p.file_name().map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned())
        };
        v.push((label, p.to_path_buf()));
    }
    v
}

/// State of the modal 文件安全检验 popup. It belongs to ONE properties target;
/// re-opening verification for a different file replaces it.
#[derive(Clone, Debug)]
pub struct VerifyState {
    pub path: PathBuf,
    pub name: String,
    /// Reference digests parsed from a checksum manifest or a pasted value.
    pub expected: crate::hash::Expected,
    /// Editable "粘贴校验值" field.
    pub manual: String,
    /// Non-fatal feedback (no usable digest found in the chosen file, etc.).
    pub note: Option<String>,
    /// Bumped whenever the baseline changes, replaying the popup animation.
    pub gen: u64,
}

impl VerifyState {
    pub fn new(path: PathBuf) -> Self {
        let name = path.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self { path, name, expected: crate::hash::Expected::default(),
               manual: String::new(), note: None, gen: 1 }
    }
}

/// 独立的「空间占用分析」窗口状态。
struct SpaceState {
    path: PathBuf,
    instance_id: u64,
    focus: PathBuf,
    scan: crate::space::ScanHandle,
    pos: Option<[f32; 2]>,
    /// 每次重扫 / 下钻自增，令矩形入场动画重播。
    gen: u64,
    /// 该结果是否已写入扫描缓存（避免每帧重复刷新缓存时间戳）。
    cached: bool,
    /// 下钻历史，支持鼠标侧键 / Alt+←→ 的前进后退。
    focus_history: Vec<PathBuf>,
    focus_pos: usize,
}

/// Per-frame snapshot of one space-analysis window.
#[derive(Clone)]
pub struct SpaceView {
    pub path: PathBuf,
    pub instance_id: u64,
    pub focus: PathBuf,
    pub root: Option<std::sync::Arc<crate::space::SpaceNode>>,
    pub progress: crate::space::ScanProgress,
    pub error: Option<String>,
    pub pos: Option<[f32; 2]>,
    pub gen: u64,
    pub can_back: bool,
    pub can_forward: bool,
    /// 结果来自缓存时，距离上次实际扫描的秒数。
    pub cached_secs: Option<f64>,
}

/// Drain a finished format.com job and publish an immutable view. Free
/// function so the UI draw can borrow other App fields mutably at the same
/// time.
fn take_format_view(st: &mut FormatState) -> FormatView {
    if let Some(slot) = &st.job {
        let done = slot.lock().ok().and_then(|mut g| g.take());
        if let Some((ok, msg)) = done {
            st.status = Some((ok, msg));
            st.job = None;
        }
    }
    FormatView {
        path: st.path.clone(), instance_id: st.instance_id,
        fs: st.fs.clone(), unit: st.unit.clone(), quick: st.quick,
        label: st.label.clone(), confirming: st.confirming,
        running: st.job.is_some(), status: st.status.clone(),
        pos: st.pos, current_unit: crate::devices::current_allocation_unit(&st.path),
    }
}

fn space_views(map: &BTreeMap<PathBuf, SpaceState>,
               cache: &BTreeMap<PathBuf, SpaceCacheEntry>) -> Vec<SpaceView> {
    map.values().map(|st| {
        let (result, mut progress) = st.scan.snapshot();
        let (root, error) = match result {
            Some(Ok(n)) => (Some(n), None),
            Some(Err(e)) => (None, Some(e)),
            None => (None, None),
        };
        // 树已经发布就一定是完成态：worker 先写 result 再置 done，中间这一帧
        // 不能让状态栏显示「扫描中」（缓存复用时尤其容易暴露）。
        if root.is_some() { progress.done = true; }
        SpaceView {
            path: st.path.clone(), instance_id: st.instance_id,
            focus: st.focus.clone(), root, progress, error,
            pos: st.pos, gen: st.gen,
            can_back: st.focus_pos > 0,
            can_forward: st.focus_pos + 1 < st.focus_history.len(),
            cached_secs: cache.get(&st.path)
                .map(|e| e.at.elapsed().as_secs_f64()),
        }
    }).collect()
}

type DeviceJobs = HashMap<u64, (PathBuf, Arc<Mutex<Option<crate::portable::ListResult>>>)>;
type WatchResult = (u64, u64, Option<(u64, u64)>, bool, bool);

/// UI 侧等选择器的最长时间：比工作线程自己的 600 s 兜底再多一点余量，只在
/// 工作线程**意外消失**（句柄断开已被 `PickJob::try_take` 兜住）时生效。
const INDEX_PICK_UI_TIMEOUT: Duration = Duration::from_secs(620);
/// UI 侧等「清空索引」的最长时间：插件侧只是拿写锁 + 删文件，正常 1 s 内
/// 就能回来；超过这个值说明组件/文件系统出了问题，必须让界面回到可用状态，
/// 不能又变成「点了就没反应」。
const INDEX_CLEAR_UI_TIMEOUT: Duration = Duration::from_secs(20);

/// 一次「添加索引范围」的非阻塞选择器请求。
///
/// 状态机：`index_command("add_root_dir"|"add_root_file")` 时创建（idle →
/// 等待中），每帧 `poll_index_ops` 里 `try_take()`；
///   * 拿到 `Some(paths)` → 写 `roots` + 重建 + 页内提示「已加入」；
///   * 拿到 `None`（取消 / 超时 / 起不来）→ 页内提示「已取消」；
///   * 句柄在这里被 `take()` 掉，所以结果**只应用一次**，不会有第二帧重复
///     追加同一条根。
struct IndexPick {
    /// true = 选文件夹，false = 选单个文件（决定提示文案）。
    folder: bool,
    job: crate::filepicker::PickJob,
    at: Instant,
}

/// UI 侧等「打开方式浏览 / 自定义背景」选择器的最长时间。
///
/// 工作线程自己还有 600 s 兜底（`filepicker::PICK_TIMEOUT`），这里只是第二道
/// 保险：万一工作线程意外消失（`PickJob::try_take` 已把「断开」兜成取消），界面
/// 也不能永久停在「等待选择…」。
const UI_PICK_TIMEOUT: Duration = Duration::from_secs(620);

/// 选择器页内提示的展示时长：3.2 s 开始淡出、4.0 s 消失（与索引页一致）。
const UI_PICK_NOTICE_LIFE: f32 = 4.0;

/// 剩下两处「点浏览就冻死主窗口」的旧调用点的身份。
///
/// 两个槽位**互相独立**：各自等自己的选择器，谁在等都不影响另一个被接受。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PickSlot {
    /// 「打开方式」对话框里的「在这台电脑上选择其它应用…」。
    OpenWith,
    /// 设置 > 外观 >「自定义背景」的「选择图片 / 视频…」。
    Background,
}

/// 一次非阻塞选择器请求的通用会话。
///
/// 与索引页的 `IndexPick` 是**同一套机制**（`filepicker::pick_async` 起工作
/// 线程 + `PickJob::try_take` 非阻塞取结果），差别只有两处：结果往哪儿落地、
/// 提示画在哪个面板里。这里只存句柄和发起时刻，不含任何等待逻辑。
struct PickWait {
    job: crate::filepicker::PickJob,
    at: Instant,
}

/// 轮询一次得到的结论（纯数据，方便单测）。
#[derive(Debug, PartialEq)]
enum PickStep {
    /// 还在等：UI 只画「等待选择…」并请求下一帧重绘。
    Pending,
    /// 已出结果：`Some(paths)` 选中了，`None` = 取消 / 起不来 / 工作线程没了。
    Got(Option<Vec<PathBuf>>),
    /// UI 侧兜底超时：放弃等待。
    Timeout,
}

/// 轮询判定：纯函数，`taken` 就是 `PickJob::try_take()` 的返回值。
fn pick_step(taken: Option<Option<Vec<PathBuf>>>, elapsed: Duration) -> PickStep {
    match taken {
        Some(found) => PickStep::Got(found),
        None if elapsed >= UI_PICK_TIMEOUT => PickStep::Timeout,
        None => PickStep::Pending,
    }
}

/// 两处非阻塞选择器的全部状态：**两个独立槽位** + 各自的页内提示。
///
/// 抽成独立小结构（而不是散在 `App` 上的几个字段）是为了让状态机能被单测直接
/// 跑起来：`App` 本身造不出来，而「进行中重复点击忽略」「两路互不串」「结果只
/// 落地一次」这三条正是这类缺陷最容易复发的地方。
#[derive(Default)]
struct PickShelf {
    openwith: Option<PickWait>,
    background: Option<PickWait>,
    openwith_notice: Option<(String, Instant, bool)>,
    background_notice: Option<(String, Instant, bool)>,
}

impl PickShelf {
    fn slot(&self, s: PickSlot) -> &Option<PickWait> {
        match s {
            PickSlot::OpenWith => &self.openwith,
            PickSlot::Background => &self.background,
        }
    }
    fn slot_mut(&mut self, s: PickSlot) -> &mut Option<PickWait> {
        match s {
            PickSlot::OpenWith => &mut self.openwith,
            PickSlot::Background => &mut self.background,
        }
    }
    fn notice(&self, s: PickSlot) -> Option<&(String, Instant, bool)> {
        match s {
            PickSlot::OpenWith => self.openwith_notice.as_ref(),
            PickSlot::Background => self.background_notice.as_ref(),
        }
    }
    fn notice_mut(&mut self, s: PickSlot) -> &mut Option<(String, Instant, bool)> {
        match s {
            PickSlot::OpenWith => &mut self.openwith_notice,
            PickSlot::Background => &mut self.background_notice,
        }
    }
    /// 能否接受新请求：**同一路**在等待时返回 false（重复点击被忽略：不叠加、
    /// 不排队），**另一路**完全不受影响。
    fn accepting(&self, s: PickSlot) -> bool { self.slot(s).is_none() }
    /// 装上新建的会话。占用中则丢弃新会话并返回 false（第二道保险；正常路径
    /// 会先在 `accepting` 那里就返回）。
    fn install(&mut self, s: PickSlot, job: crate::filepicker::PickJob) -> bool {
        if !self.accepting(s) { return false; }
        *self.slot_mut(s) = Some(PickWait { job, at: Instant::now() });
        // 新请求开始：清掉上一次的提示，免得新旧两句话并排闪。
        *self.notice_mut(s) = None;
        true
    }
    /// 取出会话（拿到结果 / 放弃等待时调用）。取出即清空 → 结果**只落地一次**。
    fn take(&mut self, s: PickSlot) -> Option<PickWait> { self.slot_mut(s).take() }
    /// 已等待秒数（没在等 → None），只给 UI 的动效节奏用。
    fn waiting_secs(&self, s: PickSlot) -> Option<f32> {
        self.slot(s).as_ref().map(|w| w.at.elapsed().as_secs_f32())
    }
    /// 写一条页内提示（不弹阻塞框）。
    fn note(&mut self, s: PickSlot, text: impl Into<String>, ok: bool) {
        *self.notice_mut(s) = Some((text.into(), Instant::now(), ok));
    }
    /// 提示是否还在展示期（含淡出）：只有这时才值得继续请帧。
    fn notice_live(&self, s: PickSlot) -> bool {
        self.notice(s)
            .is_some_and(|(_, at, _)| at.elapsed().as_secs_f32() < UI_PICK_NOTICE_LIFE)
    }
}

/// 选择器结果 → 打开方式候选：(可执行文件, 显示名)。
///
/// 多选也只认第一个（选择器在这两处都是单选模式）；显示名取文件主名，
/// `notepad.exe` → `notepad`，与原同步实现的取名规则一致。
fn openwith_pick_choice(found: Option<Vec<PathBuf>>) -> Option<(PathBuf, String)> {
    let path = found?.into_iter().next()?;
    let name = path.file_stem()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    Some((path, name))
}

/// 选择器结果 → 背景设置：(落地路径, 提示文案, 是否成功)。
///
/// 只有**存在且是普通文件**的路径才落地 —— 和 `Action::SetBackground` 的门一致，
/// 免得把已被移走的路径写进配置、下次启动背景直接失效。
fn background_pick_outcome(found: Option<Vec<PathBuf>>) -> (Option<PathBuf>, &'static str, bool) {
    match found.and_then(|v| v.into_iter().next()) {
        None => (None, "已取消选择（背景未改动）", false),
        Some(p) if p.is_file() => (Some(p), "背景已更新", true),
        Some(_) => (None, "选中的文件已不存在（背景未改动）", false),
    }
}

pub struct App {
    pub tree: Node,
    pub active_leaf: u64,
    pub theme: Theme,
    pub cfg: UiConfig,
    pub enums: Enumerator,
    pub ops: OpQueue,
    /// 主窗口内的「打开方式」对话框状态。
    /// --pick 文件选择器模式：双击文件写结果并关闭窗口，不常驻后台。
    pub picker_mode: bool,
    /// 系统集成开关（HKCU Shell 接管）。
    pub shell_mask: u32,
    pub shell_assoc: u32,
    pub shell_icons: u8,
    /// DLL 报告的当前实际生效状态。
    pub shell_applied: u32,
    pub shell_feedback: Option<(bool, String)>,
    /// 内置文档阅读器的运行时状态。
    pub reader_doc: Option<ReaderDoc>,
    /// AI 助手插件的会话与请求状态。
    pub ai: crate::ai::AiState,
    pub reader_view: u8,
    pub reader_font: f32,
    pub reader_enc: String,
    pub reader_enc_list: Vec<crate::loader::ReaderEncoding>,
    /// 非 None 即处于编辑态。
    pub reader_edit: Option<ReaderEdit>,
    /// Markdown 本地图片选择器是否展开。
    pub reader_image_picker: bool,
    /// Office 风格功能区当前标签页。
    pub reader_tab: u8,
    /// 排版视图的原地编辑：(块序号, 源码起始行, 草稿, 等待焦点)。
    pub reader_inline: Option<(usize, usize, String, bool)>,
    /// 最近一次导出结果，用于功能区状态提示。
    pub reader_export_status: Option<(bool, String)>,
    /// 已解码的本地图片纹理缓存（纹理 + 原始宽高），避免每帧重解码闪烁。
    pub reader_images: HashMap<PathBuf, Option<(TextureHandle, u32, u32)>>,
    pub plugin_disabled: HashSet<String>,
    pub plugin_uninstalled: HashSet<String>,
    /// 有未应用的系统集成改动，右上角操作按钮据此淡入。
    pub shell_pending: bool,
    /// 删除操作提交后等待视图刷新的状态。
    pub need_refresh: bool,
    pub need_refresh_seen: bool,
    pub need_refresh_frames: u8,
    pub open_with: Option<crate::openwith::Dialog>,
    /// 「新建」菜单的条目（顺序 / 自定义显示名 / 增删）。用户在「编辑菜单」
    /// 里维护，随 state.json 持久化。
    pub new_menu: Vec<crate::newitem::MenuEntry>,
    /// 「新建」按钮主区点一下要建的类型（`newitem` 的 key）。
    /// `None` = 没设过默认，主区新建空白文件。
    pub default_new: Option<String>,
    /// 菜单编辑器：None = 关闭。打开期间 Draw 直接改 `items`，关闭时落盘。
    pub new_menu_editor: Option<NewMenuEditor>,
    /// 扩展名 -> 用户选定的默认应用（在 ZenFile 内生效）。
    pub default_apps: HashMap<String, PathBuf>,
    /// 用户手动隐藏的进度窗口。
    pub hidden_op_windows: HashSet<u64>,
    pub icons: ColorIconCache,
    pub mono_icons: MonoIconCache,
    pub previews: PreviewCache,
    pub thumbs: ThumbCache,
    pub clipboard: Clipboard,
    pub nav: Vec<(crate::coloricons::ColorIcon, String, PathBuf)>,
    /// 系统 Shell 右键菜单快照（COM 对象 + 归类后的动词）。UI 在右键时
    /// 通过 Draw 的可变借用重建，点击时由 apply_one 执行动词。
    pub shell_menu: crate::shellmenu::ShellMenuState,
    pub actions: Vec<Action>,
    pub menu: MenuState,
    pub menu_rect: Option<Rect>,
    /// 主窗口 HWND，用于设置系统 DWM 背板。
    hwnd: isize,
    /// 窗口级钩子（命中测试子类化、外部拖放目标）是否已挂上。句柄可能在
    /// 第一帧之前就已取得，所以用一次性开关而不是「句柄为空」来守卫。
    shell_hooks_ready: bool,
    /// 上一次应用的 (背板类型, 深色)，避免每帧重复调用 Win32。
    /// (背板类型, 深色主题, 系统前提条件被挡住的原因)。把前提条件纳入
    /// 签名，用户在运行期打开系统「透明效果」后下一帧就会重新尝试启用。
    sys_backdrop: Option<(crate::sysbackdrop::Kind, bool, Option<&'static str>)>,
    /// 系统背板是否真的启用成功；false 时完全回退自研渐变。
    sys_backdrop_ok: bool,
    /// The ONLY owner of the close animation. All edge detection, expiry and
    /// idempotence live in `menu_exit::MenuExit`; the UI merely paints the
    /// snapshot it publishes. See that module for the invariants.
    menu_exit: crate::menu_exit::MenuExit,
    /// Cascading submenu opened by hovering a parent row.
    pub submenu: MenuState,
    pub submenu_rect: Option<Rect>,
    /// 「新建 > 编辑菜单 > 添加」在右侧弹出的面板矩形。算作菜单内部，
    /// 点它不能把整张菜单关掉。
    pub picker_rect: Option<Rect>,
    /// 子菜单是否被点击固定（悬停展开的不会固定，指针离开即收起）。
    pub submenu_pinned: bool,
    /// Menus kept alive for a short fade-out after they are dismissed.
    /// Increments whenever the primary/sub menu changes, used as an animation
    /// token so every fresh popup starts its entrance from zero.
    menu_seq: u64,
    sub_seq: u64,
    /// Palette cross-fade state for theme switches.
    theme_target: Theme,
    theme_from: Option<Theme>,
    theme_start: Instant,
    pub address: String,
    pub address_editing: bool,
    pub search: String,
    pub rename: Option<(u64, usize, String, bool)>,
    /// Exact path being renamed. Selection can change while the inline editor
    /// is open; binding the editor to this path prevents renaming the wrong
    /// file when the right-click menu is used.
    pub rename_path: Option<PathBuf>,
    /// Feedback shown when a rename fails (usually a file lock).
    pub rename_error: Option<RenameFailure>,
    /// Item just created; selected + renamed once enumeration finishes.
    pending_rename: Option<(u64, PathBuf)>,
    /// Bounded recursive-search worker results.
    search_tx: std::sync::mpsc::Sender<(u64, u64, Vec<Entry>)>,
    search_rx: std::sync::mpsc::Receiver<(u64, u64, Vec<Entry>)>,
    /// Only the newest recursive-search result is applied.
    search_gen: u64,
    /// 搜索框是否走全盘内存索引（false = 当前目录过滤）。
    index_mode: bool,
    /// 缓存的索引状态 JSON；UI 只读，避免每帧跨 FFI。
    index_status: String,
    /// 上次读取状态的时间（500ms 节流）。
    index_status_at: Instant,
    /// 索引子项统计缓存：目录 → 子项表。**每次目录枚举完成后取一次，不逐帧
    /// 跨 FFI**；有界（最多 `INDEX_DIR_CACHE_MAX` 个目录、且总估算占用
    /// ≤ `INDEX_DIR_CACHE_BYTES` = 6 MiB，超出按最久未用淘汰）。
    index_dir_stats: HashMap<PathBuf, IndexDirStats>,
    /// 上次取子项统计的时间（扫描进行中 ~700ms 节流）。
    index_dir_stats_at: Instant,
    /// 缓存项的最近使用序号（自增），淘汰时丢最小的。
    index_dir_used: u64,
    /// 标签 id → 上次取统计时的（目录, 条目数）：只有换了目录或枚举又推进了
    /// 才重取，同一份列表不会重复跨 FFI。
    index_dir_seen: HashMap<u64, (PathBuf, usize)>,
    /// 目录 → 上次「补取」的时间戳（见 `INDEX_DIR_RETRY_MS`）。
    ///
    /// 缓存淘汰后目录会欠着表，靠这张表把补取限流成「同一目录 400 ms 一次」；
    /// 早于 `INDEX_DIR_RETRY_MS` 的记录在补取时顺手清掉，所以它的大小也不会
    /// 超过「最近 400 ms 补过取」的那几个目录。
    index_dir_retry: HashMap<PathBuf, Instant>,
    /// 标签 id → 该标签当前目录的索引快照（每帧原地重建，见
    /// `index_pane_stats`）。`Draw` 按栏位自己的 `tab.id` 取表，分屏时两栏
    /// 才不会互相拿到对面目录的名字表。
    index_pane_view: HashMap<u64, IndexPaneStats>,
    /// 状态栏的「这个目录条目太多、索引状态只覆盖前 N 项」提示文本
    /// （空串 = 不显示）。取消截断后仍保留 `INDEX_TRUNC_LINGER_MS`，让状态栏
    /// 有时间把它淡出（`anim::fade` 需要文本还在才画得出来）。
    index_trunc_note: String,
    /// 上面那句提示最近一次有效的时刻（淡出保留期用）。
    index_trunc_at: Instant,
    /// 上次启动自动重建的时间。
    index_build_at: Instant,
    /// 「清空索引」的后台会话。`None` = 空闲。
    ///
    /// 缺陷修复：旧实现直接在 `Action::ClearIndex` 里同步调
    /// `loader::index_clear()`（插件侧要拿 `db` 写锁 + 删快照 + 拿 `prog`
    /// 锁），UI 线程因此在 `update` 里无限等待 —— 真机上表现为主窗口
    /// 「未响应」、快照没被删、只能强杀。现在只置一个「进行中」状态并起
    /// 工作线程，结果经 mpsc 回投，`poll_index_ops` 每帧非阻塞取一次。
    /// 进行中再点按钮会被忽略（不叠加）。
    index_clear: Option<(Instant, std::sync::mpsc::Receiver<bool>)>,
    /// 「添加文件夹 / 添加文件」的非阻塞选择器会话。`None` = 空闲。
    ///
    /// 缺陷修复：旧实现是 UI 线程同步 `pick_sync`（`while … sleep(40ms)`
    /// 最长 600 s），于是主窗口不再 pump 消息、选择器窗口也拿不到输入焦点，
    /// 两边一起僵死。现在选择器轮询跑在 `zenfile-pick-wait` 线程里。
    index_pick: Option<IndexPick>,
    /// 索引页的页内反馈（文案 + 时刻 + 是否成功）：不弹阻塞框，就地淡入
    /// 淡出。清空 / 添加范围 / 取消选择都写这里。
    index_notice: Option<(String, Instant, bool)>,
    /// 另两处旧同步 `pick_sync` 调用点（打开方式浏览 / 自定义背景）的
    /// 非阻塞选择器状态：两个独立槽位 + 各自的页内提示。
    ///
    /// 缺陷修复（与索引页同一类）：旧代码在这两个 `Action` 分支里同步等选择器
    /// 子进程（`while … sleep(40ms)`，最长 600 s），UI 线程因此不再 pump 消息，
    /// 主窗口「(未响应)」且选择器也拿不到前台焦点。现在只发起请求，结果由
    /// `poll_ui_picks` 每帧 `try_take()` 取回。
    picks: PickShelf,
    /// 最后一次**本窗口真实键鼠输入**的时刻，只给「空闲时自动索引」门控用。
    ///
    /// 不能复用 `last_activity`：那个字段只在动作分发（点按钮）与窗口激活时
    /// 更新，单纯移动指针、滚动、打字都不会碰它，拿它算空闲会永远「刚刚动过」
    /// 或者永远「一直空闲」，两种都是错的。
    ///
    /// 语义是**本窗口空闲**（ZenFile 自己的窗口里有没有键鼠事件），不是系统级
    /// 空闲：用户去别的程序里忙，这里照样会「空闲」。要看系统级空闲得调
    /// `GetLastInputInfo`，那需要新依赖，本轮不做。
    index_last_input: Instant,
    /// 空闲门的第二个起点：门控参数最后一次被用户改动的时刻。
    ///
    /// 真正的空闲起点取 `max(index_last_input, index_gate_at)`（见
    /// `index_idle_origin`）。没有它的话，在设置页里刚打开「启用索引」或刚把
    /// `idle_minutes` 改小的时候，`index_last_input` 可能是一小时前（甚至是构造
    /// 时的时间戳），空闲门在第一帧就判定为「已空闲」，表现为「开关刚打开就立刻
    /// 全盘重建」。
    index_gate_at: Instant,
    /// 上一次看到的门控参数签名；与当前值不同 = 「门控参数刚被改过」，此时把
    /// 空闲起点重设到当前时刻（见 `tick_index`）。
    ///
    /// `None` 表示「还没看到过 / 刚被显式重置」，下一次比较必然视为变化。
    index_gate_sig: Option<IndexGateSig>,
    /// View mode remembered PER DIRECTORY, not one global layout.
    dir_modes: HashMap<PathBuf, ViewMode>,
    /// Per-directory column overrides. `UiConfig::columns` remains the inherited default.
    dir_columns: HashMap<PathBuf, ColumnConfig>,
    dir_scrolls: HashMap<(u64, PathBuf), f32>,
    /// Persistent file staging station shown at the bottom of the nav pane.
    pub staging: Vec<PathBuf>,
    /// 导航窗格「收藏」：文件与文件夹混排，顺序即用户添加顺序。
    pub favorites: Vec<PathBuf>,
    /// 文件 / 空白右键菜单的自定义（顺序 + 显隐）。
    pub menu_cfg: crate::contextmenu::MenuCustom,
    pub stage_panel_open: bool,
    /// Layout used when a directory has no remembered mode.
    default_view_mode: ViewMode,
    pub maximized: bool,
    /// Active section index on the settings tab.
    pub settings_section: usize,
    /// Active sub-page on Settings > Plugins (0 = 已安装, 1 = 插件市场).
    pub plugin_subpage: usize,
    /// 当前打开的插件整页设置（None = 插件列表）。不持久化，重启回到列表。
    pub plugin_detail: Option<String>,
    /// zenfile.recovery 插件面板状态（扫描结果 / 选中项 / 恢复反馈）。
    pub recovery: RecoveryUi,
    /// 后台恢复任务的回传通道：(0 扫描 / 1 恢复, JSON)。
    recovery_rx: Option<std::sync::mpsc::Receiver<(u8, String)>>,
    /// 压缩包虚拟页是否递归平铺显示包内全部条目。
    pub archive_flat: bool,
    /// 便携设备虚拟页的后台枚举任务：tab id -> (目标虚拟路径, 结果槽)。
    device_jobs: DeviceJobs,
    pub cloud: Arc<crate::cloud::CloudManager>,
    cloud_jobs: HashMap<u64, crate::cloud::listing::ListJob>,
    cloud_generation: u64,
    pub cloud_ui: crate::cloud::ui::CloudUiState,
    cloud_accounts: HashMap<String, crate::cloud::ui::CloudAccountState>,
    cloud_accounts_job: Option<crate::cloud::ui::CloudAccountsJob>,
    cloud_accounts_started: bool,
    cloud_store_job: Option<crate::cloud::ui::CloudSessionJob>,
    cloud_logout_jobs: HashMap<String, crate::cloud::ui::CloudSessionJob>,
    /// 地址栏目录下拉是否列出系统属性文件夹。
    pub show_system: bool,
    /// 后台文件操作最大并发路数（设置 > 系统 可调）。
    pub max_concurrency: usize,
    /// 复制/移动默认策略与自定义线程数。
    pub copy_policy: zenfile_core::model::CopyPolicy,
    pub copy_threads: usize,
    /// 上次轮询跨窗口标签投送目录的时刻。
    last_ipc_poll: std::time::Instant,
    window_focused: bool,
    /// Task Manager page: periodic process snapshot (only while visible).
    last_proc_poll: std::time::Instant,
    /// 回收站虚拟页：上次把后台快照写进 DirView 的时刻。
    last_recycle_poll: std::time::Instant,
    /// 后台 UAC 提权新建任务：(job id, 目标窗格)。提权在独立线程执行，
    /// 结果由 poll_new_jobs 回收，避免阻塞 egui 主循环。
    pending_new: Vec<(u64, u64)>,
    /// 上次并入视图的回收站快照版本；只在变化时重建 DirView。
    recycle_gen: u64,
    /// 当前打开的确认弹窗。
    confirm: Option<ConfirmKind>,
    /// 粘贴冲突确认期间挂起的提交参数：(目标目录, 是否剪切, 源列表)。
    /// 用户在弹窗中选择替换策略后才真正 submit_with_conflict。
    paste_pending: Option<(PathBuf, bool, Vec<PathBuf>)>,
    /// 永久删除确认期间挂起的回收站项路径；确认后走 RecyclePurge。
    purge_pending: Option<Vec<PathBuf>>,
    /// 属性窗口里的「文件安全检验」弹窗。
    verify: Option<VerifyState>,
    /// 自绘校验文件选择器（替代系统 Open 对话框）。
    picker: Option<FilePickerState>,
    /// Precomputed backdrop textures and the live video frame pump.
    pub backdrop: Backdrop,
    /// 自研菜单模糊（menu_backdrop==1）：回读本帧下层像素做菜单底板。
    pub live_blur: crate::live_blur::LiveBlur,
    /// Custom image / video path for the main window background.
    pub background: Option<PathBuf>,
    /// Remappable chords, shared with dispatch and the settings page.
    pub shortcuts: Shortcuts,
    /// Command index currently recording a new chord (None = not recording).
    pub shortcut_capture: Option<usize>,
    /// Last assignment error (e.g. a conflicting chord).
    pub shortcut_error: String,
    /// Detached windows must not overwrite the main window's restored tabs.
    persist_paths: bool,
    /// Advanced-search popup visibility.
    pub search_panel: bool,
    /// Last known outer window rect (points), persisted for the next launch.
    window_rect: Option<[f32; 4]>,
    /// Set by the explicit quit action so the close path cannot swallow it.
    force_quit: bool,
    /// Absolute screen position + open time of the themed tray popup.
    /// 0 = new tab, 1 = restore last location, 2 = ask on startup.
    startup_mode: u8,
    /// Paths offered by the "restore session?" prompt.
    ask_restore: Option<Vec<PathBuf>>,
    /// Self-drawn Properties windows, one entry per open target so several can
    /// stay open at once (opening a second never overwrites the first).
    properties: BTreeMap<PathBuf, PropertiesState>,
    /// Target of property actions emitted without an explicit path; updated by
    /// `FocusProperty` whenever the user interacts with a specific window.
    properties_active: PathBuf,
    /// Monotonic id handed to each new Properties window so its viewport key is
    /// stable even after other windows close and indices shift.
    property_instance: u64,
    /// 格式化向导（同一时刻只开一个）。
    format_dialog: Option<FormatState>,
    /// 空间占用分析窗口，按分析目标隔离，可同时开多个。
    space_windows: BTreeMap<PathBuf, SpaceState>,
    /// 已完成的扫描结果缓存（目标路径 -> 树 + 完成时刻）。
    space_cache: BTreeMap<PathBuf, SpaceCacheEntry>,
    space_instance: u64,
    space_gen: u64,
    /// 属性窗口专用缩略图缓存：与文件列表分开，避免 96 px 请求和列表
    /// 的 32 px 请求互相把对方的缓存条目判为过期，导致图标回退成默认。
    pub prop_thumbs: ThumbCache,
    /// 按键预览的遮罩层内容（None = 关闭）。
    pub preview: Option<crate::ui::PreviewState>,
    /// 设置页「按下要用的键」的捕获状态：下一键/鼠标键直接变成绑定。
    pub preview_capture: bool,
    /// 对话框探测线程只启动一次。
    dlgbar_started: bool,
    /// 「完全接管 → 注入应用」登记的文件夹与扫描结果。
    pub inject_dirs: Vec<std::path::PathBuf>,
    pub inject_scan: Vec<(std::path::PathBuf, Vec<String>)>,
    /// 目录名转成的 `'static` 标签：只在重扫时生成一次，不随帧泄漏。
    pub inject_labels: Vec<&'static str>,
    /// Shared WOF compression worker state (driven by the active window).
    property_gen: u64,
    /// Path the global compression worker is currently acting on, so a finished
    /// job can re-stat exactly that folder and refresh its on-disk size.
    compact_path: PathBuf,
    /// Rising-edge latch: true once the last compression job reported done.
    compact_finished: bool,
    /// MD5 / SHA-1 results cached by path; keyed off (size, mtime) so an
    /// edited file is never shown a stale digest. Shared with the hash worker
    /// thread so completion writes straight into it.
    hash_cache: std::sync::Arc<std::sync::Mutex<HashMap<PathBuf, HashCacheEntry>>>,
    compact_scan: Arc<Mutex<Option<crate::compact::Snapshot>>>,
    compact_progress: Arc<Mutex<crate::compact::Progress>>,
    compact_stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Self-drawn file-operation window visibility.
    operations_open: bool,
    /// Screen position captured once when the transfer viewport opens.
    operations_pos: Option<[f32; 2]>,
    /// Rising-edge tracker so an auto-opened window stays closed when hidden.
    seen_busy: bool,
    /// Window hidden in the tray: skip background work and idle at 500 ms.
    suspended: bool,
    /// Pre-created hidden window waiting for a Win+E / Shell open command.
    hot_mode: bool,
    /// Gates publication of the hot ready file until one frame has presented.
    hot_ready_phase: crate::hotwindow::HotReadyPhase,
    /// Orders title/visibility and defers creation of the replacement hot window.
    hot_handoff: Option<crate::hotwindow::HotHandoff>,
    /// Blocks Win32 show requests until the hot handoff explicitly allows them.
    prewarm_window_guard: Option<tray::HiddenWindowGuard>,
    pub press: PressState,
    /// 插件扩展点注册表：清单、贡献点与可编辑设置值。
    pub plugin_registry: PluginRegistry,
    /// 插件页最近一次操作反馈（是否成功 + 文本）。
    pub archive_status: Option<(bool, String)>,
    pub id_gen: u64,
    watch_stamps: HashMap<u64, (u64, u64)>,
    watch_pending: HashMap<u64, Instant>,
    /// 目录时间戳的后台通道：绘制线程只收发结果，`metadata` 不在 UI 线程。
    /// The final flag marks an immediate post-reload baseline probe.
    watch_tx: std::sync::mpsc::Sender<(u64, PathBuf, u64, bool, bool)>,
    watch_rx: std::sync::mpsc::Receiver<WatchResult>,
    watch_inflight: HashMap<u64, u64>,
    last_watch: Instant,
    last_save: Instant,
    /// One process-wide FIFO writer for every state.json snapshot.
    state_writer: StateWriter,
    /// At most one unfinished ordinary save; dirty remains set while it runs.
    state_saves: StateSaveQueue,
    /// 退出时排队的最终快照。窗口此时已经消失，等它落盘只在后台发生。
    exit_ticket: Option<StateSaveTicket>,
    /// Serialized startup snapshot used to distinguish unchanged fields after
    /// a prewarmed hot process claims the main-instance slot.
    startup_baseline: Option<serde_json::Value>,
    /// Shell/index initialization is deferred until after the first frame has
    /// been submitted so it cannot delay the first present.
    startup_tasks_pending: bool,
    startup_tasks_at: Option<Instant>,
    /// Enabled only after a successful strict hot-handoff claim.
    merge_with_disk: bool,
    /// Generation of the most recently enqueued snapshot.
    state_generation: u64,
    /// Retry gate after a background write failure.
    state_retry_at: Option<Instant>,
    /// Exponential backoff, reset only after the latest snapshot succeeds.
    state_retry_delay: Duration,
    last_activity: Instant,
    last_trim: Instant,
    dirty: bool,
    focus_search: bool,
    focus_address: bool,
}

#[derive(Clone, Debug)]
pub struct PropStat {
    pub kind: String,
    pub size: u64,
    pub disk_size: u64,
    pub files: usize,
    pub dirs: usize,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub readonly: bool,
    pub hidden: bool,
    pub system: bool,
    /// Local SMB shares and the item's DACL, both read off the UI thread.
    pub share: crate::sysinfo::ShareInfo,
    pub acl: crate::sysinfo::AclInfo,
    pub flags: Vec<String>,
    /// True when the target is a real directory. Icon customization is a
    /// folder-only feature and must never be inferred from a translated kind
    /// string or from a stat snapshot that has not arrived yet.
    pub is_dir: bool,
    /// True when the target is exactly a drive root (e.g. `D:\`). Drives get a
    /// disk type label, a disk icon and the 格式化 / 磁盘清理 cards instead of
    /// the 属性 / 文件检验 cards.
    pub is_drive: bool,
    /// File-system name of the volume (NTFS / FAT32 / exFAT / ReFS), if known.
    pub fs_type: Option<String>,
    /// Current per-folder icon and the share published for exactly this folder.
    pub icon: crate::foldericon::IconInfo,
    pub own_share: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RenameFailure {
    pub path: PathBuf,
    pub name: String,
    pub new_name: String,
    pub error: String,
    pub holders: String,
    /// Captured once so the independent viewport opens centred and does not
    /// snap back when the user drags it.
    pub pos: Option<[f32; 2]>,
}

/// One in-flight MD5/SHA-1/SHA-256 job. A fresh Arc per request means a slow worker
/// on a huge file can never overwrite the result of a newer request, and the
/// cancel flag lets a closed window stop the read loop immediately.
#[derive(Clone)]
struct HashJob {
    result: Arc<Mutex<Option<crate::hash::Outcome>>>,
    read: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
}

/// Per-frame, immutable view of the hash card state.
#[derive(Clone, Debug)]
pub enum HashView {
    /// Nothing computed yet (the card offers a 计算 button).
    Idle,
    Running { read: u64, total: u64 },
    Done { md5: String, sha1: String, sha256: String },
    Error(String),
}

impl HashJob {
    fn snapshot(&self) -> HashView {
        let finished = self.result.lock().ok().and_then(|g| g.clone());
        match finished {
            Some(crate::hash::Outcome::Done(d)) => HashView::Done {
                md5: d.md5, sha1: d.sha1, sha256: d.sha256 },
            Some(crate::hash::Outcome::Failed(e)) => HashView::Error(e),
            // A cancelled job is simply "not computed" again.
            Some(crate::hash::Outcome::Cancelled) => HashView::Idle,
            None => HashView::Running {
                read: self.read.load(Ordering::Relaxed),
                total: self.total,
            },
        }
    }
}

/// A previously computed MD5 / SHA-1 / SHA-256 digest, cached so re-opening the same
/// unchanged file skips the (potentially multi-gigabyte) recompute. The size
/// and mtime act as a cheap identity check: any change invalidates the cache
/// and surfaces a "未更新" hint next to 计算校验值 until the user recomputes.
#[derive(Clone, Serialize, Deserialize)]
struct HashCacheEntry {
    size: u64,
    mtime: u64,
    md5: String,
    sha1: String,
    /// Old cache files predate SHA-256; a missing/empty value invalidates the
    /// entry so the UI never shows a blank SHA-256 row as if it were valid.
    #[serde(default)]
    sha256: String,
}

/// `(size, mtime_secs)` for a regular file, used to key / validate the hash
/// cache. Directories and unreadable paths return `None`.
fn hash_size_mtime(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    if m.is_dir() { return None; }
    let mt = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some((m.len(), mt))
}

/// Per-frame snapshot handed to the UI layer.
#[derive(Clone, Debug)]
pub struct PropertiesView {
    pub path: PathBuf,
    /// Matches the source `PropertiesState::instance_id`; used to build a
    /// stable viewport key so several Properties windows coexist.
    pub instance_id: u64,
    pub stat: Option<PropStat>,
    /// Resolved at open time with `Path::is_dir()`, so the UI can decide
    /// immediately instead of defaulting to "folder" while async stat runs.
    pub is_dir: bool,
    /// True when the target is a drive root. Drives show disk type / icon and
    /// the 格式化 / 磁盘清理 cards instead of 属性 / 文件检验.
    pub is_drive: bool,
    /// Last values actually written to disk.
    pub readonly: bool,
    pub hidden: bool,
    /// Switch values as shown in the dialog; applied by 应用 / 确定.
    pub draft_readonly: bool,
    pub draft_hidden: bool,
    /// Active tab: 0 常规, 1 共享, 2 安全, 3 个性化.
    pub tab: u8,
    /// Result of the last write operation on this dialog (text, is_error).
    pub status: Option<(String, bool)>,
    /// Restart Manager holder list. `None` means the background scan is
    /// still running; `Some(vec![])` means "scanned, no holders".
    pub holders: Option<Vec<crate::filelock::Holder>>,
    /// Screen position (egui points) captured when the dialog was opened.
    pub pos: Option<[f32; 2]>,
    /// Incremented for each new Properties window; scopes its UI animation state.
    pub page_gen: u64,
    /// In-window compression sub-panel state.
    pub compact: CompactView,
    /// MD5 / SHA-1 card state on the 常规 tab.
    pub hash: HashView,
    /// Set when a cached hash exists but the file's size / mtime have since
    /// changed, so the card can show a "未更新" hint next to 计算校验值.
    pub hash_stale: bool,
}

#[derive(Clone, Debug)]
pub struct CompactView {
    pub open: bool,
    /// Bumped on every open so the panel replay its entrance animation.
    pub gen: u64,
    pub fmt: u8,
    pub auto: bool,
    pub efficient: bool,
    pub skip_on: bool,
    pub skip: String,
    pub snapshot: Option<crate::compact::Snapshot>,
    pub progress: crate::compact::Progress,
}

struct PropertiesState {
    path: PathBuf,
    /// Stable id so the rendering viewport key survives other windows closing.
    instance_id: u64,
    is_dir: bool,
    result: Arc<Mutex<Option<PropStat>>>,
    readonly: bool,
    hidden: bool,
    draft: (bool, bool),
    tab: u8,
    pos: Option<[f32; 2]>,
    status: Option<(String, bool)>,
    holders: Arc<Mutex<Option<Vec<crate::filelock::Holder>>>>,
    page_gen: u64,
    compact_open: bool,
    compact_gen: u64,
    compact_fmt: u8,
    compact_auto: bool,
    compact_efficient: bool,
    compact_skip_on: bool,
    compact_skip: String,
    hash: Option<HashJob>,
    /// True when the target is a drive root; drives show the 格式化 / 磁盘清理
    /// cards instead of 属性 / 文件检验.
    is_drive: bool,
    /// A digest prefilled from the hash cache so an unchanged file opens with
    /// its MD5 / SHA-1 already shown (no recompute).
    hash_preset: Option<HashView>,
    /// The cached digest exists but (size, mtime) no longer match, so the card
    /// shows a "未更新" hint until the user recomputes.
    hash_stale: bool,
}

#[cfg(windows)]
fn file_attributes(path: &Path) -> (bool, bool, bool) {
    use std::os::windows::fs::MetadataExt;
    match std::fs::metadata(path) {
        Ok(m) => {
            let a = m.file_attributes();
            (a & 0x1 != 0, a & 0x2 != 0, a & 0x4 != 0)
        }
        Err(_) => (false, false, false),
    }
}

#[cfg(not(windows))]
fn file_attributes(_path: &Path) -> (bool, bool, bool) { (false, false, false) }

#[cfg(windows)]
fn write_file_attributes(path: &Path, readonly: bool, hidden: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
    };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let a = GetFileAttributesW(wide.as_ptr());
        if a == u32::MAX { return Err("无法读取文件属性".into()); }
        let mut n = a;
        if readonly { n |= FILE_ATTRIBUTE_READONLY; } else { n &= !FILE_ATTRIBUTE_READONLY; }
        if hidden { n |= FILE_ATTRIBUTE_HIDDEN; } else { n &= !FILE_ATTRIBUTE_HIDDEN; }
        if SetFileAttributesW(wide.as_ptr(), n) == 0 {
            return Err("无法写入文件属性".into());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_file_attributes(_p: &Path, _r: bool, _h: bool) -> Result<(), String> {
    Err("仅 Windows 支持修改文件属性".into())
}

/// Record the outcome of a Properties write so the dialog can show inline
/// feedback instead of silently doing nothing. Targets the window that is
/// currently focused (`properties_active`).
fn set_prop_status(app: &mut App, res: Result<String, String>) {
    if let Some(st) = app.properties.get_mut(&app.properties_active) {
        st.status = Some(match res {
            Ok(m) => (if m.trim().is_empty() { "操作已完成".to_string() } else { m }, false),
            Err(e) => (e, true),
        });
    }
}

/// Centre a fixed-size child viewport on the window that opened it. `dx/dy`
/// cascade several dialogs so they do not stack exactly on top of each other.
fn child_viewport_pos(ctx: &Context, w: f32, h: f32, dx: f32, dy: f32) -> Option<[f32; 2]> {
    ctx.input(|i| {
        let outer = i.viewport().outer_rect?;
        let mon = i.viewport().monitor_size
            .unwrap_or(egui::vec2(f32::INFINITY, f32::INFINITY));
        let x = (outer.center().x - w * 0.5 + dx)
            .clamp(8.0, (mon.x - w - 8.0).max(8.0));
        let y = (outer.center().y - h * 0.5 + dy)
            .clamp(8.0, (mon.y - h - 8.0).max(8.0));
        Some([x, y])
    })
}

/// Real on-disk size of a file, honouring NTFS / WOF compression. Falls back
/// to the logical length when the size API is unavailable.
#[cfg(windows)]
fn real_disk_size(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut hi: u32 = 0;
    let low = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut hi) };
    if low == u32::MAX {
        return std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    ((hi as u64) << 32) | (low as u64)
}

#[cfg(not(windows))]
fn real_disk_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Bounded iterative walk - never holds a whole tree in memory.
fn compute_stat(path: &Path) -> PropStat {
    let md = std::fs::metadata(path).ok();
    let (created, modified, accessed) = md.as_ref()
        .map(|m| (m.created().ok(), m.modified().ok(), m.accessed().ok()))
        .unwrap_or((None, None, None));
    let (readonly, hidden, system) = file_attributes(path);
    let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let is_drive = zenfile_core::model::is_drive_root(path);
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut size = 0u64;
    let mut disk_size = 0u64;
    if is_dir {
        // Folders report a REAL on-disk total: each file's compressed-aware
        // size (via GetCompressedFileSizeW). Without this, NTFS / WOF
        // compression is invisible in 磁盘占用 and 占用空间 — the panel and
        // Explorer would disagree after a compress. Drives keep a cheap
        // cluster-aligned estimate so we never walk an entire volume.
        let mut stack: VecDeque<PathBuf> = VecDeque::new();
        stack.push_back(path.to_path_buf());
        let mut seen = 0usize;
        while let Some(dir) = stack.pop_front() {
            if seen >= MAX_ENTRIES { break; }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue; };
            for de in rd.flatten() {
                if seen >= MAX_ENTRIES { break; }
                seen += 1;
                let Ok(m) = de.metadata() else { continue; };
                if m.is_dir() { dirs += 1; stack.push_back(de.path()); }
                else if m.is_file() {
                    files += 1;
                    let len = m.len();
                    size = size.saturating_add(len);
                    if !is_drive { disk_size = disk_size.saturating_add(real_disk_size(&de.path())); }
                }
            }
        }
        if is_drive { disk_size = size.div_ceil(4096) * 4096; }
    } else {
        size = md.as_ref().map(|m| m.len()).unwrap_or(0);
        files = 1;
        disk_size = real_disk_size(path);
    }
    let is_drive = zenfile_core::model::is_drive_root(path);
    let ext = path.extension().map(|x| x.to_string_lossy().to_uppercase()).unwrap_or_default();
    let (kind, fs_type) = if is_drive {
        let t = crate::sysinfo::drive_type_label(path);
        let fs = crate::sysinfo::volume_fs(path);
        (t, fs)
    } else if is_dir {
        ("文件夹".to_string(), None)
    } else if ext.is_empty() {
        ("文件".to_string(), None)
    } else {
        (format!("{ext} 文件"), None)
    };
    let share = crate::sysinfo::shares();
    let acl = crate::sysinfo::acl(path);
    let flags = crate::sysinfo::attribute_flags(path);
    let icon = crate::foldericon::read(path);
    let own_share = crate::sysinfo::current_share_for(path);
    PropStat { kind, size, disk_size, files, dirs, created, modified, accessed,
               readonly, hidden, system, share, acl, flags, is_dir, is_drive, fs_type, icon, own_share }
}

fn spawn_stat(path: PathBuf, out: Arc<Mutex<Option<PropStat>>>) {
    let _ = std::thread::Builder::new()
        .name("zenfile-props".into())
        .spawn(move || {
            let st = compute_stat(&path);
            if let Ok(mut g) = out.lock() { *g = Some(st); }
        });
}

/// Re-read ONLY the security descriptor and patch the existing stat in place.
/// `RefreshProperties` replaces `result` with a fresh empty Arc, which blanks
/// every card (sizes, timestamps, hash, holders) and replays the page reveal
/// for a single permission click. `optimistic` also pins the just-granted
/// trustee to the right the user clicked, so the ACL table follows immediately
/// instead of waiting for a second `icacls` round-trip.
fn refresh_acl_only(app: &mut App, path: &Path, optimistic: Option<(&str, &str, bool)>) {
    let mut info = crate::sysinfo::acl(path);
    if let Some((principal, code, allow)) = optimistic {
        let label = match code {
            "RX" => "读取和执行",
            "W" => "写入",
            "M" => "修改",
            "F" => "完全控制",
            _ => "特殊权限",
        };
        if let Some(e) = info.entries.iter_mut().find(|e| e.name == principal) {
            e.rights = label.to_owned();
            e.allow = allow;
        } else if !principal.is_empty() {
            info.entries.insert(0, crate::sysinfo::AclEntry {
                name: principal.to_owned(),
                rights: label.to_owned(),
                allow,
                inherited: false,
            });
        }
        info.error = None;
    }
    if let Some(st) = app.properties.get_mut(&app.properties_active) {
        if st.path == path {
            if let Ok(mut g) = st.result.lock() {
                if let Some(v) = g.as_mut() { v.acl = info; }
            }
        }
    }
}

/// Restart Manager needs its own session and can block for a few hundred
/// milliseconds; it must never run inside the draw loop. A fresh Arc makes
/// a re-scan show "正在检测…" until the new result arrives, and a stale
/// worker can never overwrite a newer scan.
fn spawn_holders(path: PathBuf, out: Arc<Mutex<Option<Vec<crate::filelock::Holder>>>>) {
    let _ = std::thread::Builder::new()
        .name("zenfile-holders".into())
        .spawn(move || {
            let hs = crate::filelock::holders(&path);
            if let Ok(mut g) = out.lock() { *g = Some(hs); }
        });
}

/// A folder scan touches every file's metadata, so it also runs off the draw
/// loop. Each call gets a fresh Arc; a slow old worker can never overwrite a
/// newer scan result.
/// Hashing a multi-gigabyte file must not stall the draw loop. The worker
/// publishes either outcome into `out` once, and bumps `read` as it goes so
/// the properties window can show a live percentage.
fn spawn_hashes(
    path: PathBuf,
    out: Arc<Mutex<Option<crate::hash::Outcome>>>,
    read: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("zenfile-hash".into())
        .spawn(move || {
            let outcome = crate::hash::compute_file(&path, &read, &cancel);
            if let Ok(mut g) = out.lock() { *g = Some(outcome); }
        });
}

/// Begin (or restart) the hash job for the currently open properties target.
fn start_hashes(app: &mut App) {
    let Some(st) = app.properties.get_mut(&app.properties_active) else { return; };
    // Closing/refreshing a dialog must stop the previous read loop first.
    if let Some(old) = st.hash.take() { old.cancel.store(true, Ordering::Relaxed); }
    if st.is_dir { return; }
    let result = Arc::new(Mutex::new(None));
    let read = Arc::new(AtomicU64::new(0));
    let total = crate::hash::file_len(&st.path);
    let cancel = Arc::new(AtomicBool::new(false));
    let job = HashJob { result: result.clone(), read: read.clone(), total, cancel: cancel.clone() };
    spawn_hashes(st.path.clone(), result, read, cancel);
    st.hash = Some(job);
}

fn spawn_compact_scan(
    path: PathBuf, skips: Vec<String>, efficient: bool,
    out: Arc<Mutex<Option<crate::compact::Snapshot>>>,
) {
    let _ = std::thread::Builder::new()
        .name("zenfile-compact-scan".into())
        .spawn(move || {
            let snap = crate::compact::scan(&path, &skips, efficient);
            if let Ok(mut g) = out.lock() { *g = Some(snap); }
        });
}

/// Re-scan the current Properties target with the panel's skip settings.
fn compact_rescan(app: &mut App) {
    let Some(st) = app.properties.get_mut(&app.properties_active) else { return; };
    let path = st.path.clone();
    let skips = if st.compact_skip_on { crate::compact::parse_skips(&st.compact_skip) }
                else { Vec::new() };
    let efficient = st.compact_efficient;
    let out = Arc::new(Mutex::new(None));
    spawn_compact_scan(path, skips, efficient, out.clone());
    app.compact_scan = out;
}

fn is_cloud_listing_path(path: &Path) -> bool {
    is_cloud(path)
}

/// Build a download only from the current remote Entry. No local metadata or
/// network probe is allowed on the UI thread; the worker creates directories
/// and resolves a fresh provider target.
fn cloud_download_spec(entry: &Entry) -> Option<crate::cloud::download::DownloadSpec> {
    if entry.is_dir {
        return None;
    }
    let (provider, remote) = cloud_source(&entry.path)?;
    if remote.is_empty() {
        return None;
    }
    let downloads = dirs::download_dir().or_else(|| {
        std::env::var_os("USERPROFILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .map(|home| home.join("Downloads"))
    })?;
    Some(crate::cloud::download::DownloadSpec {
        provider: provider.clone(),
        remote_path: format!("/{remote}"),
        dest: downloads.join("ZenFile").join(&provider).join(&entry.name),
        size: entry.size,
    })
}

fn restorable_path_with_probe(path: &Path, local_is_dir: impl FnOnce(&Path) -> bool) -> bool {
    if crate::cloud::path::cloud_namespace_candidate(path) {
        return is_cloud(path);
    }
    is_virtual(path) || local_is_dir(path)
}

fn restorable_path(path: &Path) -> bool {
    restorable_path_with_probe(path, |path| path.is_dir())
}

fn persisted_startup_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<PathBuf> {
    paths.into_iter()
        .map(PathBuf::from)
        .filter(|path| restorable_path(path))
        .take(8)
        .collect()
}

fn persistable_path(path: &Path) -> bool {
    !crate::cloud::path::malformed_cloud_namespace(path)
}

/// 「曲线」页：切换一条指标曲线的显示。返回配置是否真的变了。
///
/// `series` 越界（历史配置 / 手工改坏的数据）直接忽略；只剩最后一条时不允许
/// 关闭——文件操作窗一条曲线都不画就失去了这张图的意义，UI 上另有一条状态行
/// 把这条保底规则写出来，免得用户以为开关失灵。
fn opchart_toggle(cfg: &mut crate::opchart::OpChartCfg, series: u8) -> bool {
    let Some(s) = crate::opchart::Series::from_index(series as usize) else { return false };
    // 用「启用位有没有真的变」判定结果，而不是「调用是否发生」：关最后一条时
    // `set_on` 会静静地拒绝，这里若一律报「改过了」，就会白写一次状态文件。
    let before = cfg.active;
    cfg.set_on(s, !cfg.on(s));
    if cfg.active == 0 {
        // `set_on` 自己已经保证至少一条；这里再兜一层，改动并行代码时就算
        // 那条规则被弄丢，也只会「关不掉」，不会让整张图空掉。
        cfg.set_on(s, true);
    }
    cfg.active != before
}

/// 「曲线」页：把一条曲线的颜色循环到调色板的下一个槽位。返回配置是否变了。
///
/// 调色板固定 8 格，`cycle_color` 只在「没被其它曲线占用」的槽之间走，因此
/// 换色只可能落在合法槽位上，不需要额外的越界检查。
fn opchart_cycle_color(cfg: &mut crate::opchart::OpChartCfg, series: u8) -> bool {
    let Some(s) = crate::opchart::Series::from_index(series as usize) else { return false };
    // 与 `opchart_toggle` 一样按前后状态判定：颜色真的挪了才置 `dirty`，
    // 否则就是白写一次状态文件。
    let before = *cfg;
    cfg.cycle_color(s);
    *cfg != before
}

/// 「曲线」页：曲线选择与配色一起恢复出厂默认（速度 + 硬盘读取 + 硬盘写入）。
///
/// 与另外两个动作同样返回「配置是否变了」，这样 `apply_one` 里三个分支写法
/// 一致，也便于单测直接覆盖 App 真正调用的这段代码；本来就是默认值时不该
/// 白写一次状态文件。
fn opchart_reset(cfg: &mut crate::opchart::OpChartCfg) -> bool {
    let before = *cfg;
    cfg.reset();
    *cfg != before
}

fn filesystem_watch_allowed(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path)
}

fn watch_result_is_current(current_generation: u64, result_generation: u64) -> bool {
    current_generation == result_generation
}

fn is_direct_parent(child: &Path, parent: &Path) -> bool {
    child.parent() == Some(parent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloudLogoutGate {
    Open,
    SavePending,
    Unavailable,
}

fn cloud_logout_gate(
    provider: &str,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &HashMap<String, crate::cloud::ui::CloudSessionJob>,
) -> CloudLogoutGate {
    if !crate::cloud::ui::is_known_provider(provider) || logout_jobs.contains_key(provider) {
        CloudLogoutGate::Unavailable
    } else if crate::cloud::ui::pending_save_provider(store_job, provider) {
        CloudLogoutGate::SavePending
    } else {
        CloudLogoutGate::Open
    }
}

fn cloud_logout_blocks_clicks(ui: &crate::cloud::ui::CloudUiState) -> bool {
    ui.logout_confirm.is_some()
}

fn request_cloud_logout(
    ui: &mut crate::cloud::ui::CloudUiState,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &HashMap<String, crate::cloud::ui::CloudSessionJob>,
    provider: &str,
) -> CloudLogoutGate {
    let gate = cloud_logout_gate(provider, store_job, logout_jobs);
    if gate == CloudLogoutGate::Open {
        ui.request_logout(provider);
    }
    gate
}

fn begin_confirmed_cloud_logout(
    manager: Arc<crate::cloud::CloudManager>,
    ui: &mut crate::cloud::ui::CloudUiState,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &mut HashMap<String, crate::cloud::ui::CloudSessionJob>,
    provider: String,
) -> bool {
    if cloud_logout_gate(&provider, store_job, logout_jobs) != CloudLogoutGate::Open {
        return false;
    }
    let Some(provider) = ui.confirm_logout(&provider) else {
        return false;
    };
    let job = crate::cloud::ui::spawn_clear_session(manager, provider.clone());
    logout_jobs.insert(provider, job);
    true
}

fn require_hot_window_guard(
    hwnd: isize,
    hot_mode: bool,
) -> eframe::Result<Option<tray::HiddenWindowGuard>> {
    if !hot_mode {
        return Ok(None);
    }
    let guard = tray::HiddenWindowGuard::new(hwnd).ok_or_else(|| {
        eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "failed to install transparent hot-window visibility guard",
        )))
    })?;
    if !tray::show_transparent_hwnd(hwnd) {
        return Err(eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "failed to show hot window as visible and transparent",
        ))));
    }
    Ok(Some(guard))
}

fn apply_watch_result(
    tab_id: u64,
    stamp: (u64, u64),
    complete: bool,
    baseline: bool,
    stamps: &mut HashMap<u64, (u64, u64)>,
    pending: &mut HashMap<u64, Instant>,
    now: Instant,
) {
    if baseline {
        stamps.insert(tab_id, stamp);
        pending.remove(&tab_id);
        return;
    }
    match stamps.get(&tab_id) {
        Some(old) if *old == stamp => {
            pending.remove(&tab_id);
        }
        Some(_) => {
            stamps.insert(tab_id, stamp);
            if complete {
                pending.entry(tab_id).or_insert(now);
            }
        }
        // First sighting is only a baseline. Treating it as a change made every
        // freshly opened directory reload itself once.
        None => {
            stamps.insert(tab_id, stamp);
            pending.remove(&tab_id);
        }
    }
}

fn reset_watch_baseline(
    tab_id: u64,
    stamps: &mut HashMap<u64, (u64, u64)>,
    pending: &mut HashMap<u64, Instant>,
    inflight: &mut HashMap<u64, u64>,
) {
    stamps.remove(&tab_id);
    pending.remove(&tab_id);
    inflight.remove(&tab_id);
}

// ---------------------------------------------------------------------------
// 索引子项统计：列表「大小」列的霓虹占用条 + 未索引时的扫光动画
//
// 数据来自插件 `zf_index_dir_stats`。**每次目录枚举完成后取一次，不逐帧
// 跨 FFI**：枚举推进（或换目录）才重取，扫描进行中最多 ~700ms 重取一次当前
// 目录，索引未启用 / ABI 缺符号时完全不做。
// ---------------------------------------------------------------------------

/// 缓存里保留多少个目录的子项统计（超出按最久未用淘汰）。
const INDEX_DIR_CACHE_MAX: usize = 8;
/// 这个缓存的**字节**预算 —— `docs/performance.md` 的红线是「每个缓存按字节
/// LRU 淘汰」，只按目录数封顶不算数：一个 20,000 条的大目录本身就能占几 MB。
///
/// 记账口径（推导见下面 `INDEX_CHILD_OVERHEAD` / `INDEX_LOAD_*`）：
/// 每条子项 ≈ `(名字 len + 64 B) × 1.5`，每条目录再加路径与固定头。
/// 于是：普通目录（50 条、名字 ~16 B）≈ 6 KB；2,000 条 ≈ 235 KB；
/// 插件允许的最大目录（`DIR_STATS_MAX_ITEMS` = 20,000 条）≈ 2.3 MiB。
///
/// 6 MiB 的取值依据：**至少装得下两个满额大目录**（分屏 / 来回切标签时两栏
/// 同时是大目录也不能互相挤掉，否则霓虹条会凭空消失）+ 一圈普通目录；
/// 同时把最坏情况钉死在 6 MiB（≈ 一个满额目录 2.6 倍），不随目录数 /
/// 目录大小增长。常规目录（2,000 条 ≈ 235 KB × `INDEX_DIR_CACHE_MAX` = 8
/// ≈ 1.9 MiB）其实先撞的是条数上限，字节预算只对大目录生效。
const INDEX_DIR_CACHE_BYTES: usize = 6 * 1024 * 1024;
/// 每条子项的固定开销（≈ 64 B），与 [`INDEX_LOAD_NUM`] 一起给出保守估算。
///
/// 推导（`HashMap<String, IndexChild>`，`IndexChild` = `u64 size` + `u8 state`）：
/// * `String` 头 24 B（ptr/cap/len）+ 堆上名字 `len` 字节（分配器按 16 B 取整，
///   这里不计取整的损耗，交给下面的装载因子折算吸收）；
/// * 值 `IndexChild` 16 B（`u64` + `u8` + 7 B 对齐填充）；
/// * 键值对在 hashbrown 的桶里还要一个 1 B 的控制字节，且桶数组按
///   `(24 + 16 + 1)` 的整数倍分配 —— 24 + 16 = 40，实际约 41 B/桶；
/// * 再留出「名字很短的目录」这一档的余量，取整到 64 B。
const INDEX_CHILD_OVERHEAD: usize = 64;
/// 装载因子折算的分子（配合 `INDEX_LOAD_DEN`）。
///
/// hashbrown 的桶数组按 **1 / 装载因子** 放大：即使按 7/8 的最大装载率算，
/// 每条真实条目也要摊到 ~1.14 个桶；而 `HashMap::reserve` 之后实际占用常常
/// 停在 1/2 ~ 7/8 之间，于是「每条条目摊到的桶数」可达 2 倍。取 1.5 倍是个
/// 折中：比真实最好情况保守 30%+，又不会让预算虚高到装不下东西。
const INDEX_LOAD_NUM: usize = 3;
const INDEX_LOAD_DEN: usize = 2;
/// 每条目录的固定开销（`PathBuf` 头 + `IndexDirStats` 字段 + 哈希桶）。
const INDEX_DIR_ENTRY_OVERHEAD: usize = 64;
/// 扫描进行中重取当前目录统计的最小间隔。
const INDEX_DIR_REFRESH_MS: u64 = 700;
/// 被淘汰（或被字节预算挤掉）的目录「补取一次」的最小间隔。
///
/// 缓存是有界的，一个目录随时可能被挤出去；如果只按「枚举推进」触发取数，
/// 被挤掉的目录在用户换目录之前会一直「没有数据」（霓虹条 / 扫光消失）。
/// 这里给补取设三重闸门：**同一目录 400 ms 内最多一次**、**每帧最多一个**、
/// 只在当前帧没有别的取数动作时才发起，绝不可能变成逐帧跨 FFI。
const INDEX_DIR_RETRY_MS: u64 = 400;
/// 状态栏「目录条目被截断」提示的淡出保留期（毫秒）。
///
/// 提示文本本身要留到 `anim::fade` 把 alpha 降到 0 之后才能撤：截断消失的
/// 那一帧就把文本清掉，状态栏会「啪」地少一截。`anim::SLOW`（0.15 s）走完
/// 淡出，留 600 ms 足够，也不会让过期文案在切目录后继续挂在状态栏上。
const INDEX_TRUNC_LINGER_MS: u64 = 600;

/// 一个子项（文件或目录）的索引统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexChild {
    /// 文件字节数；目录是子树内文件字节和。
    pub size: u64,
    /// 0 = 已完整索引，1 = 索引中（扫描在跑，还没有这一条），2 = 未收录。
    pub state: u8,
}

/// 一个目录的子项统计快照（有界缓存里的一项）。
#[derive(Clone, Debug, Default)]
pub struct IndexDirStats {
    /// 最近一次写入的自增序号：淘汰时丢最小的（LRU）。
    used: u64,
    /// 这一条只是「插件正忙」的占位（`state:"busy"`），不是真数据。
    ///
    /// 占位条目只为「这一帧也别把文件画成未收录」而存在：`missing_state` 取
    /// 1（索引中 = 扫光），并且下一帧起由 `refresh_index_dir_stats` 的补取
    /// 通道（同一目录 400 ms 内最多一次）替换成真数据。
    busy: bool,
    /// 「表里没有这个名字」该当作什么状态：仅「扫描进行中」才是 1（索引中，
    /// 画扫光），ready / idle / error 都是 2（未收录，只留极淡的轨道）。
    /// idle 也按 2 处理 —— 否则没建过索引的机器上整页文件会永远在扫光。
    pub missing_state: u8,
    /// 子项名 → 统计。用 `Arc` 是为了让每帧交给 `Draw` 的只是引用计数克隆，
    /// 不用把一个几千条的目录表逐帧深拷贝一遍。
    pub children: std::sync::Arc<HashMap<String, IndexChild>>,
    /// 插件的 `items` 是否被它的上界截断（条目 20,000 条 / 字节 3 MiB 兜底）。
    ///
    /// 截断**只**表示「表是前缀」，不表示出错：已有的条目照画，缺的部分按
    /// `missing_state` 处理，绝不能把整个目录降级成「未收录」。当前可见目录
    /// 被截断时，状态栏会多一句淡入淡出的说明（见 `index_trunc_note`）。
    pub truncated: bool,
}

/// 交给 `Draw` 的「某个标签（栏位）当前目录」的索引快照。
///
/// 为什么要按标签分开：分屏时两栏是**两个不同目录**，`Draw` 里只放一张表
/// 的话，另一栏的行会拿自己目录的名字去查对面目录的表 —— 名字撞上就画错位
/// 的霓虹条，撞不上就把有索引的文件画成「未收录」。所以 App 每帧按标签 id
/// 铺一张小表（`App::index_pane_view`），`Draw` 只按栏位自己的 `tab.id` 取。
///
/// 值里全是引用计数克隆（`Arc`）+ 两个小字段，每帧重建的成本是「标签数」级。
#[derive(Clone, Debug, Default)]
pub struct IndexPaneStats {
    /// 该标签当前目录的子项表（缺数据时是共享的空表）。
    pub children: std::sync::Arc<HashMap<String, IndexChild>>,
    /// 表里没有这个名字时的状态：1 = 索引中（扫光），2 = 未收录。
    pub missing_state: u8,
    /// 该目录的条目被插件截断（只影响提示，不影响画法）。
    pub truncated: bool,
}

/// 一个标签要用的快照：`None` = 这个目录当前欠着表（被淘汰 / 还没取过）。
///
/// 缺数据时给共享空表 + `missing_state = 2`（未收录），画法与「没有索引数据」
/// 完全一致，等 `refresh_index_dir_stats` 的补取成功后再变成真数据 —— 中途
/// 不会闪成别的状态，也不会被当成错误。
fn index_pane_entry(entry: Option<&IndexDirStats>) -> IndexPaneStats {
    IndexPaneStats {
        children: match entry {
            Some(s) => std::sync::Arc::clone(&s.children),
            None => empty_index_children(),
        },
        missing_state: entry.map(|s| s.missing_state).unwrap_or(2),
        truncated: entry.map(|s| s.truncated).unwrap_or(false),
    }
}

/// 按标签铺出「每个栏位该用哪张表」。
///
/// 纯函数（只读缓存 + 一组 `(标签 id, 目录)`），单测可以直接喂两个标签两个
/// 目录，断言两栏各自拿到自己那一张 —— 这正是分屏用错表那个 bug 的回归点。
/// `App::rebuild_index_pane_view` 走的是同一个 `index_pane_entry`，所以这条
/// 单测覆盖的映射就是真机那条路径（只是它自己按 `tree` 遍历标签）。
#[cfg_attr(not(test), allow(dead_code))]
fn index_pane_stats<'a>(
    tabs: impl IntoIterator<Item = (u64, &'a Path)>,
    cache: &HashMap<PathBuf, IndexDirStats>,
) -> HashMap<u64, IndexPaneStats> {
    let mut out = HashMap::new();
    for (tab_id, dir) in tabs {
        out.insert(tab_id, index_pane_entry(cache.get(dir)));
    }
    out
}

/// 从「欠着表的可见目录」里挑一个可以补取的（`None` = 这次不补）。
///
/// 两道闸门，缺一条就会变成逐帧跨 FFI：
/// * **同一目录 `INDEX_DIR_RETRY_MS`（400 ms）内最多补一次** —— 记录在
///   `last` 里，比这个间隔老的记录先被清掉（顺带把这张表的大小钉在「最近
///   400 ms 补过的那几个目录」）；
/// * **一次调用只返回一个** —— 调用方每帧只调一次，于是每帧最多一个 FFI。
///
/// 补取失败（ABI 异常）时目录不会进缓存，仍是候选，所以要靠 400 ms 的节流兜
/// 住重试频率：单个目录最坏 2.5 次/秒，不会更密。
fn pick_index_dir_retry(
    candidates: &[PathBuf],
    last: &mut HashMap<PathBuf, Instant>,
    now: Instant,
) -> Option<PathBuf> {
    let window = Duration::from_millis(INDEX_DIR_RETRY_MS);
    last.retain(|_, at| now.saturating_duration_since(*at) < window);
    for dir in candidates {
        if last.contains_key(dir) { continue; }
        last.insert(dir.clone(), now);
        return Some(dir.clone());
    }
    None
}

/// 从 `zf_index_status` 的 JSON 里取条目数。解析失败 / 缺字段一律当 0
/// （「清空」判定用：条目数为 0 才算真的空了）。
fn index_entries(status: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(status)
        .ok()
        .and_then(|v| v.get("entries").and_then(|x| x.as_u64()))
        .unwrap_or(0)
}

/// 清空是否真的生效：状态 JSON 能解析、条目数为 0、且没有扫描在跑（否则
/// 数字可能只是「刚清空、扫描正准备写回来」的中间态）。
///
/// 纯函数，单测直接喂 JSON —— 后台线程只用它的结论，UI 不会因此阻塞。
fn index_clear_verdict(status: Option<&str>) -> bool {
    let Some(s) = status else { return false };
    // 插件报 busy（本帧拿不到锁）时它根本没说「有没有条目」，不能据此报成功。
    if index_is_busy(s) { return false; }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return false };
    // 必须**明确**给出 entries：字段缺失说明这份状态不是我们认识的格式，
    // 不能因为「取不到就当 0」而报一个假成功。
    if v.get("entries").and_then(|x| x.as_u64()).is_none() { return false; }
    let running = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
    index_entries(s) == 0 && !running
}

/// 把一条路径并进 `;` 分隔的 `roots` 串（大小写不敏感去重）。
///
/// 返回 `None` 表示这条路径已经在范围里（或为空），调用方据此避免「选同一条
/// 根」把快照重建两遍。抽成纯函数是为了让「选择器结果只应用一次 / 不重复追加」
/// 能被单测直接覆盖，不必构造一整个 `App`。
fn push_root_unique(current: &str, add: &str) -> Option<String> {
    let add = add.trim();
    if add.is_empty() { return None; }
    let mut parts: Vec<String> = current.split(';')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.iter().any(|p| p.eq_ignore_ascii_case(add)) { return None; }
    parts.push(add.to_owned());
    Some(parts.join(";"))
}

/// `state:"busy"` —— 插件侧的「本帧拿不到锁，暂时不知道」。
///
/// 插件为了**永不阻塞 UI 线程**，`status_json` / `dir_stats_json` 都用
/// `try_lock` / `try_read`：拿不到就立刻回 `state:"busy"`。宿主必须把它当成
/// 「本帧无新信息」：保持上一帧的状态、上一帧的霓虹条与扫光，
/// **绝不能**当成 `idle` / 空索引 / 「未收录」—— 否则清空或扫描收尾的那
/// 几百毫秒里，整页会先被抹掉再长回来（闪烁），甚至永久停在「未收录」。
fn index_is_busy(json: &str) -> bool { index_status_state(json) == "busy" }

/// 用一份新的状态 JSON 覆盖上一份；`state:"busy"` 的帧**不覆盖**。
///
/// 返回 true 表示这一帧真的有信息（调用方据此重取子项统计 / 重置计时）。
/// 抽成纯函数是为了让「busy 不覆盖上一帧」这条规则可以被单测直接盯住 ——
/// 它是「清空时霓虹条不闪烁、状态卡不跳字」的唯一保证。
fn merge_index_status(prev: &mut String, new: &str) -> bool {
    if index_is_busy(new) { return false; }
    *prev = new.to_owned();
    true
}

/// 目录统计**已有的那一条**：只有在「本来没有真数据」时才给出「忙」占位。
///
/// 返回 `None` = 保持缓存原样（已经有真数据，一个像素都别动）；
/// 返回 `Some(stats)` = 写入这条占位：`missing_state = 1`（索引中 → 扫光），
/// `busy = true`（下一帧由补取通道替换成真数据）。
/// 注意占位**永远不会**是 `missing_state = 2`（未收录）：那会把「暂时不知道」
/// 画成「这个文件没被索引」，正是之前那一版闪烁的来源。
fn busy_placeholder(prev: Option<&IndexDirStats>) -> Option<IndexDirStats> {
    if prev.map_or(false, |s| !s.busy) { return None; }
    Some(IndexDirStats { missing_state: 1, busy: true, ..Default::default() })
}

/// 解析 `zf_index_dir_stats` 的 JSON（真实契约见 `loader::index_dir_stats`）。
///
/// 只用 `serde_json::Value` 按名取字段，所以**未知的顶层 / 子项字段一律忽略**
/// 而不是报错：插件以后加字段（比如更细的耗时）不会把整个目录打成「未收录」。
/// 任何缺字段都退化成「未收录」，绝不 panic，也绝不把未知状态当成「已完整
/// 索引」。
///
/// `truncated` 显式读取（缺省 `false`）：它表示 `items` 只是前缀，画法不变，
/// 只用来给状态栏一句非阻塞提示，**不**参与「这个目录有没有索引」的判断。
///
/// `state:"busy"` 是特例：插件本帧拿不到锁。它的 `missing_state` 取 1
/// （索引中 = 扫光），不是 2（未收录）——「暂时不知道」绝不能表达成
/// 「这个文件没被索引」。正常路径下 `fetch_index_dir_stats` 会在写缓存前
/// 就拦下 busy，这里是二道保险。
fn parse_index_dir_stats(js: &str) -> IndexDirStats {
    let mut out = IndexDirStats { missing_state: 2, ..Default::default() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(js) else { return out };
    let state = v.get("state").and_then(|x| x.as_str()).unwrap_or("");
    let complete = v.get("complete").and_then(|x| x.as_bool()).unwrap_or(false);
    out.missing_state = if state == "busy" || (!complete && state == "scanning") {
        1
    } else {
        2
    };
    out.truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
    let mut map = HashMap::new();
    if let Some(items) = v.get("items").and_then(|x| x.as_object()) {
        map.reserve(items.len().min(4096));
        for (name, c) in items {
            let size = c.get("s").and_then(|x| x.as_u64()).unwrap_or(0);
            let k = c.get("k").and_then(|x| x.as_u64()).unwrap_or(2) as u8;
            map.insert(name.clone(), IndexChild { size, state: k.min(2) });
        }
    }
    out.children = std::sync::Arc::new(map);
    out
}

/// 从索引状态 JSON 里取 `state`（形如 `"state":"ready"`，键序固定）。
/// 只做子串查找，避免为了每帧一次判断反序列化整份 JSON。
fn index_status_state(json: &str) -> &str {
    let Some(i) = json.find("\"state\":\"") else { return "" };
    let rest = &json[i + 9..];
    match rest.find('"') {
        Some(j) => &rest[..j],
        None => "",
    }
}

/// 没有索引快照时交给 `Draw` 的空表（共享一份，避免每帧分配）。
fn empty_index_children() -> std::sync::Arc<HashMap<String, IndexChild>> {
    static EMPTY: std::sync::OnceLock<std::sync::Arc<HashMap<String, IndexChild>>> =
        std::sync::OnceLock::new();
    EMPTY.get_or_init(|| std::sync::Arc::new(HashMap::new())).clone()
}

/// 一条目录快照的估算内存占用。
///
/// 口径（保守，宁可高估）：每条子项 `(名字 len + INDEX_CHILD_OVERHEAD)` 再乘
/// `INDEX_LOAD_NUM / INDEX_LOAD_DEN`（装载因子折算），目录本身算路径 UTF-16
/// 长度 + 固定头。推导见 `INDEX_DIR_CACHE_BYTES` / `INDEX_CHILD_OVERHEAD`。
fn index_dir_stats_cost(dir: &Path, stats: &IndexDirStats) -> usize {
    let mut bytes = dir.as_os_str().len()
        .saturating_mul(2) // Windows 路径是 UTF-16 存储
        .saturating_add(INDEX_DIR_ENTRY_OVERHEAD);
    for name in stats.children.keys() {
        let per = name.len().saturating_add(INDEX_CHILD_OVERHEAD);
        bytes = bytes.saturating_add(per.saturating_mul(INDEX_LOAD_NUM) / INDEX_LOAD_DEN);
    }
    bytes
}

/// 缓存当前的估算占用（字节）。
fn index_dir_cache_bytes(cache: &HashMap<PathBuf, IndexDirStats>) -> usize {
    cache.iter().fold(0usize, |acc, (k, v)| acc.saturating_add(index_dir_stats_cost(k, v)))
}

/// 把缓存压回预算内：目录数 ≤ `INDEX_DIR_CACHE_MAX` **且** 字节 ≤
/// `INDEX_DIR_CACHE_BYTES`，两个上限都按「最久未用」（`used` 最小）优先淘汰。
///
/// 只在 `len() > 1` 时淘汰：刚取到的那条目录统计必须留下。否则一个 20,000 条
/// 的大目录会把自己挤掉，列表反而一条条都没有（比超预算更糟）。
fn trim_index_dir_cache(cache: &mut HashMap<PathBuf, IndexDirStats>) {
    while cache.len() > 1
        && (cache.len() > INDEX_DIR_CACHE_MAX
            || index_dir_cache_bytes(cache) > INDEX_DIR_CACHE_BYTES)
    {
        let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.used).map(|(k, _)| k.clone())
        else { break };
        cache.remove(&oldest);
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, detached: Option<PathBuf>,
               select_path: Option<PathBuf>, picker_mode: bool, hot_mode: bool,
               persisted: Persisted) -> eframe::Result<Self> {
        hot_trace("app_new_enter", || format!("hot={hot_mode} detached={detached:?}"));
        // Install the fail-closed guard before starting any hot-mode workers or
        // publishing readiness. Returning Err aborts this optional prewarm
        // process through eframe so the launcher can fall back to a cold start.
        let hwnd = if hot_mode {
            use raw_window_handle::HasWindowHandle as _;
            cc.window_handle()
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    raw_window_handle::RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                    _ => None,
                })
                .unwrap_or_else(|| crate::sysbackdrop::find_hwnd_by_title(crate::edition::HOT_TITLE))
        } else {
            0
        };
        let prewarm_window_guard = require_hot_window_guard(hwnd, hot_mode)?;
        hot_trace("prewarm_guard_ready", || format!("hot={hot_mode} hwnd={hwnd:#x} guard={}", prewarm_window_guard.is_some()));
        let mut p = persisted;
        let default_apps: HashMap<String, PathBuf> = p.default_apps.iter()
            .map(|(k, v)| (k.clone(), PathBuf::from(v))).collect();
        let theme = Theme::load(p.dark, &crate::loader::paths().assets);
        theme::apply_visuals(&cc.egui_ctx, theme);
        // 给窗口类设深色背景刷：系统缩放时新暴露区域用它擦除，避免黑块。
        tray::set_root_background((theme.list_bg.r(), theme.list_bg.g(), theme.list_bg.b()));
        // The tray thread needs a way to wake this event loop after the shell
        // has been hidden (no redraw events are generated for a hidden root).
        tray::bind_ui_context(&cc.egui_ctx);
        if hot_mode && !crate::hotwindow::start_command_watcher(&cc.egui_ctx) {
            eprintln!("ZenFile: failed to start hidden hot-window command watcher");
        }
        hot_trace("command_watcher_started", || format!("hot={hot_mode}"));
        // 硬盘信息在后台线程采集；它写完缓存要靠这个上下文唤醒事件循环，
        // 否则属性页/状态栏要等用户下一次交互才看到速度。
        crate::diskinfo::bind_ui_context(&cc.egui_ctx);

        // Layout is one struct; older state files only had the two pane
        // toggles, so seed the rest from defaults when `layout` is absent.
        // Files written before the drag-and-drop blueprint existed are
        // migrated once, honouring their legacy booleans.
        let mut layout = p.layout.unwrap_or(LayoutConfig {
            show_nav: p.show_nav,
            show_preview: p.show_preview,
            blueprint_version: 0,
            ..LayoutConfig::default()
        });
        layout.migrate_legacy();
        let layout = layout.clamped();
        let columns = p.columns.unwrap_or_default().clamped();
        let directory_columns = std::mem::take(&mut p.directory_columns)
            .into_iter()
            .map(|(path, cfg)| (PathBuf::from(path), cfg.clamped()))
            .collect::<HashMap<_, _>>();

        let sort = match p.sort.as_str() {
            "Modified" => SortKey::Modified,
            "Type" => SortKey::Type,
            "Size" => SortKey::Size,
            _ => SortKey::Name,
        };
        let mode = match p.view_mode.as_str() {
            "ExtraLarge" => ViewMode::ExtraLarge,
            "Large" => ViewMode::Large,
            "Medium" => ViewMode::Medium,
            "Small" => ViewMode::Small,
            "List" => ViewMode::List,
            "Tiles" => ViewMode::Tiles,
            "Content" => ViewMode::Content,
            // 旧配置里的 "Icons" 是原来的唯一图标网格，迁移到大图标。
            "Icons" => ViewMode::Large,
            _ => ViewMode::Details,
        };
        let startup_mode = match p.startup_mode.as_str() {
            "last" => 1u8,
            "ask" => 2u8,
            _ => 0u8,
        };
        let detached = detached.filter(|path| restorable_path(path));
        let saved_paths: Vec<PathBuf> = persisted_startup_paths(p.paths.iter().map(String::as_str));
        // Default is ONE fresh tab ("This PC"), never the whole old session.
        let mut roots: Vec<PathBuf> = match &detached {
            Some(path) => vec![path.clone()],
            None => match startup_mode {
                1 if !saved_paths.is_empty() => saved_paths.clone(),
                _ => vec![this_pc_path()],
            },
        };
        let ask_restore = if detached.is_none() && startup_mode == 2 && !saved_paths.is_empty() {
            Some(saved_paths.clone())
        } else { None };
        if roots.is_empty() { roots.push(this_pc_path()); }
        let root = roots[0].clone();
        if let Some(path) = &detached {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                if hot_mode { crate::edition::HOT_TITLE.to_string() }
                else { format!("{} — {}", crate::edition::PRODUCT, folder_name(path)) },
            ));
        }

        let mut tabs = Vec::with_capacity(roots.len());
        for (i, path) in roots.iter().enumerate() {
            let mut tab = Tab::new(i as u64 + 1, path.clone());
            tab.view.sort = sort;
            tab.view.desc = p.desc;
            tab.view_mode = mode;
            // 「在磁盘中显示」：首个标签落下时要选中并滚到目标文件。
            if i == 0 {
                if let Some(sel) = &select_path {
                    tab.view.reveal = Some(sel.clone());
                }
            }
            tabs.push(tab);
        }
        let tab_count = tabs.len();
        let pane = Pane { id: 1, tabs, active: 0 };
        let (search_tx, search_rx) = std::sync::mpsc::channel::<(u64, u64, Vec<Entry>)>();
        // 目录时间戳探针的后台线程：网络盘掉线时 metadata 可阻塞数十秒，
        // 只能在独立线程里做，结果经通道回到绘制线程。
        let (watch_tx, watch_jobs) =
            std::sync::mpsc::channel::<(u64, PathBuf, u64, bool, bool)>();
        let (watch_done_tx, watch_rx) =
            std::sync::mpsc::channel::<(u64, u64, Option<(u64, u64)>, bool, bool)>();
        // Startup also removes only stale temp files whose owning process is
        // gone. All later snapshots from this process share this one writer.
        let state_writer = StateWriter::spawn(state_file());
        std::thread::Builder::new()
            .name("zf-dir-watch".into())
            .spawn(move || {
                while let Ok((tab_id, path, generation, complete, baseline)) = watch_jobs.recv() {
                    let stamp = crate::loader::dir_stamp(&path);
                    if watch_done_tx
                        .send((tab_id, generation, stamp, complete, baseline))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        let (cloud, cloud_init_error) = match crate::cloud::CloudManager::new() {
            Ok(manager) => (manager, None),
            Err(error) => (crate::cloud::CloudManager::unavailable(), Some(error)),
        };
        let cloud = Arc::new(cloud);
        let mut ops = OpQueue::with_policy(p.copy_policy, 4);
        ops.install_cloud_manager(Arc::clone(&cloud));
        let inject_dirs: Vec<std::path::PathBuf> = p.inject_dirs.iter().map(Into::into).collect();
        let mut app = Self {
            tree: Node::Leaf(pane),
            active_leaf: 1,
            theme,
            cfg: UiConfig {
                layout,
                columns,
                column_scope: p.column_scope.min(1),
                zoom: p.zoom.clamp(0.7, 2.0),
                pc_expanded: p.pc_expanded,
                fav_expanded: p.fav_expanded,
                silent_start: p.silent_start,
                // The registry is the source of truth for autostart.
                autostart: tray::autostart_enabled(),
                // 用枚举归一化而不是写死上限：新增材质时无需再改 clamp，
                // 任何越界的历史值都会安全地落到 Material::None。
                menu_material: menu_material_setting(p.menu_material),
                window_material: Material::from_u8(p.window_material).as_u8(),
                background_dim: p.background_dim.clamp(0.15, 0.9),
                preview_key: p.preview_key,
                hover_preview: p.hover_preview,
                hover_delay_ms: p.hover_delay_ms.clamp(200, 3000),
                rename_click_ms: if p.rename_click_ms == 0 {
                    system_double_click_ms()
                } else {
                    clamp_rename_click_ms(p.rename_click_ms)
                },
                dialog_mode: p.dialog_mode.unwrap_or(
                    if p.dialog_bar.unwrap_or(true) { 1 } else { 0 }),
                dialog_bar_confirm: p.dialog_bar_confirm,
                fast_recycle: p.fast_recycle,
                    menu_backdrop: if cfg!(feature = "mini") { 0 } else { p.menu_backdrop },
                menu_window: p.menu_window,
                menu_max_height: p.menu_max_height,
                folder_open_mode: p.folder_open_mode.min(3),
                restore_up_scroll: p.restore_up_scroll,
                restore_up_selection: p.restore_up_selection,
                visual_hidden: p.visual_hidden,
                visual_system: p.visual_system,
                visual_ntfs: p.visual_ntfs,
                // 快照已在 `initialized_persisted_snapshot` 里归一化过；
                // 这里再走一遍是幂等的，也让直接构造 App 的调用方同样安全。
                op_chart: normalized_op_chart(p.op_chart_active, p.op_chart_colors),
            },
            enums: Enumerator::new(),
            ops,
            icons: ColorIconCache::default(),
            mono_icons: MonoIconCache::default(),
            previews: PreviewCache::default(),
            thumbs: ThumbCache::default(),
            clipboard: Clipboard::default(),
            nav: nav_entries(),
            shell_menu: crate::shellmenu::ShellMenuState::default(),
            actions: Vec::new(),
            menu: None,
            menu_rect: None,
            hwnd: 0,
            shell_hooks_ready: false,
            sys_backdrop: None,
            sys_backdrop_ok: false,
            menu_exit: crate::menu_exit::MenuExit::default(),
            submenu: None,
            submenu_rect: None,
            picker_rect: None,
            submenu_pinned: false,
            menu_seq: 0,
            sub_seq: 0,
            theme_target: theme,
            theme_from: None,
            theme_start: Instant::now(),
            address: display_path(&root),
            address_editing: false,
            search: String::new(),
            rename: None,
            rename_path: None,
            rename_error: None,
            pending_rename: None,
            search_tx,
            search_rx,
            search_gen: 0,
            dir_modes: HashMap::new(),
            dir_columns: directory_columns,
            dir_scrolls: HashMap::new(),
            staging: p.staging.iter().map(PathBuf::from).collect(),
            favorites: p.favorites.iter().map(PathBuf::from).collect(),
            menu_cfg: p.menu_cfg.clone(),
            // Transient UI state: the flyout must always start CLOSED after a
            // restart, even if the previous session was closed while open.
            stage_panel_open: false,
            default_view_mode: mode,
            maximized: false,
            // 打开设置默认落在「常规」；写常量而不是 0，分区表再重排也不会偏。
            settings_section: crate::ui::SEC_GENERAL,
            plugin_subpage: 0,
            plugin_detail: None,
            recovery: RecoveryUi::default(),
            recovery_rx: None,
            archive_flat: false,
            device_jobs: HashMap::new(),
            cloud,
            cloud_jobs: HashMap::new(),
            cloud_generation: 0,
            cloud_ui: crate::cloud::ui::CloudUiState::default(),
            cloud_accounts: Self::cloud_provider_ids()
                .into_iter()
                .map(|id| (id, crate::cloud::ui::CloudAccountState::Unknown))
                .collect(),
            cloud_accounts_job: None,
            cloud_accounts_started: false,
            cloud_store_job: None,
            cloud_logout_jobs: HashMap::new(),
            show_system: p.show_system,
            picker_mode,
            shell_mask: p.shell_mask,
            shell_assoc: p.shell_assoc,
            shell_icons: p.shell_icons,
            shell_applied: crate::loader::shellint_status(),
            shell_feedback: None,
            shell_pending: false,
            need_refresh: false,
            need_refresh_seen: false,
            need_refresh_frames: 0,
            max_concurrency: 4,
            last_ipc_poll: std::time::Instant::now(),
            window_focused: true,
            last_proc_poll: std::time::Instant::now() - Duration::from_secs(1),
            last_recycle_poll: std::time::Instant::now(),
            pending_new: Vec::new(),
            recycle_gen: 0,
            confirm: None,
            paste_pending: None,
            purge_pending: None,
            verify: None,
            picker: None,
            backdrop: Backdrop::new(),
            live_blur: crate::live_blur::LiveBlur::new(),
            background: p.background.map(PathBuf::from).filter(|q| q.is_file()),
            shortcuts: Shortcuts::from_pairs(&p.shortcuts),
            shortcut_capture: None,
            shortcut_error: String::new(),
            persist_paths: detached.is_none(),
            search_panel: false,
            window_rect: p.window,
            force_quit: false,
            startup_mode,
            ask_restore,
            properties: BTreeMap::new(),
            properties_active: PathBuf::new(),
            property_instance: 0,
            format_dialog: None,
            space_windows: BTreeMap::new(),
            space_cache: BTreeMap::new(),
            space_instance: 0,
            space_gen: 0,
            prop_thumbs: ThumbCache::default(),
            preview: None,
            preview_capture: false,
            dlgbar_started: false,
            inject_dirs,
            inject_scan: Vec::new(),
            inject_labels: Vec::new(),
            property_gen: 0,
            hash_cache: spawn_hash_cache_load(),
            compact_scan: Arc::new(Mutex::new(None)),
            compact_progress: Arc::new(Mutex::new(crate::compact::Progress::default())),
            compact_stop: Arc::new(AtomicBool::new(true)),
            compact_path: PathBuf::new(),
            compact_finished: false,
            operations_open: false,
            operations_pos: None,
            open_with: None,
            new_menu: p.new_menu.unwrap_or_else(crate::newitem::default_menu),
            default_new: p.default_new,
            new_menu_editor: None,
            default_apps,
            hidden_op_windows: HashSet::new(),
            seen_busy: false,
            suspended: hot_mode || (p.silent_start && detached.is_none() && !picker_mode),
            hot_mode,
            hot_ready_phase: crate::hotwindow::HotReadyPhase::new(hot_mode),
            hot_handoff: None,
            prewarm_window_guard,
            press: PressState::default(),
            ai: crate::ai::AiState::default(),
            plugin_registry: {
                let mut reg = PluginRegistry::default();
                reg.load_manifests(
                    parse_manifests(crate::loader::plugin_manifests_json()
                        .as_deref().unwrap_or("[]")),
                    parse_contributions(crate::loader::plugin_contributions_json()
                        .as_deref().unwrap_or("[]")),
                );
                reg.apply_saved_settings(&p.plugin_settings);
                for id in &p.plugin_uninstalled { reg.uninstall(id); }
                for id in &p.plugin_disabled { reg.set_enabled(id, false); }
                reg
            },
            archive_status: p.archive_status.clone(),
            reader_doc: None,
            reader_view: 0,
            reader_font: p.plugin_settings.get("zenfile.reader/font_size")
                .and_then(|s| s.parse::<f32>().ok()).unwrap_or(15.0),
            reader_enc: String::new(),
            reader_enc_list: crate::loader::reader_encodings(),
            reader_edit: None,
            reader_image_picker: false,
            reader_tab: 0,
            reader_inline: None,
            reader_export_status: None,
            reader_images: HashMap::new(),
            plugin_disabled: p.plugin_disabled.iter().cloned().collect(),
            plugin_uninstalled: p.plugin_uninstalled.iter().cloned().collect(),
            copy_policy: p.copy_policy,
            copy_threads: p.copy_threads,
            id_gen: tab_count as u64 + 2,
            watch_stamps: HashMap::new(),
            watch_pending: HashMap::new(),
            watch_tx: watch_tx.clone(),
            watch_rx,
            watch_inflight: HashMap::new(),
            last_watch: Instant::now(),
            last_save: Instant::now(),
            state_writer,
            state_saves: StateSaveQueue::default(),
            exit_ticket: None,
            startup_baseline: None,
            startup_tasks_pending: !hot_mode,
            startup_tasks_at: None,
            merge_with_disk: false,
            state_generation: 0,
            state_retry_at: None,
            state_retry_delay: Duration::ZERO,
            last_activity: Instant::now(),
            last_trim: Instant::now() - Duration::from_secs(61),
            dirty: false,
            focus_search: false,
            focus_address: false,
            index_mode: false,
            index_status: String::new(),
            index_status_at: Instant::now() - Duration::from_secs(10),
            index_dir_stats: HashMap::new(),
            index_dir_stats_at: Instant::now() - Duration::from_secs(10),
            index_dir_used: 0,
            index_dir_seen: HashMap::new(),
            index_dir_retry: HashMap::new(),
            index_pane_view: HashMap::new(),
            index_trunc_note: String::new(),
            index_trunc_at: Instant::now() - Duration::from_secs(10),
            index_build_at: Instant::now(),
            // 缺陷修复引入的三个「进行中」状态：启动时全部空闲。
            index_clear: None,
            index_pick: None,
            index_notice: None,
            // 打开方式 / 自定义背景两处选择器：启动时都空闲。
            picks: PickShelf::default(),
            index_last_input: Instant::now(),
            // 构造时两个起点都是「现在」：程序刚启动不可能已经空闲，空闲门要
            // 重新走满 `idle_minutes` 才可能打开。
            index_gate_at: Instant::now(),
            index_gate_sig: None,
        };
        // 把持久化的自定义 7-Zip 路径下发给插件 DLL。
        if let Some(v) = app.plugin_registry.setting("zenfile.archive", "sevenzip_path") {
            crate::loader::archive_set_sevenzip(&v);
        }
        // 删除路径的全局开关必须与设置页一致，否则「关掉」只改内存里的配置。
        crate::fast_recycle::set_enabled(app.cfg.fast_recycle);
        app.sync_recovery_plugin();
        if let Some(error) = cloud_init_error {
            app.ops
                .push_msg(format!("云盘不可用：{error}"), true);
        }
        for i in 0..tab_count { app.start_load(1, i); }
        // Shell reconciliation and index startup are deliberately deferred to
        // the first update's tail, then run only after a 100 ms post-present
        // delay. Hot windows keep them disabled.
        // Capture only after layout migration and defaults have settled. This
        // is the exact live document that later hot-handoff merges compare.
        // Cold starts never merge with disk, so avoid serializing it there.
        app.startup_baseline = startup_baseline_for_mode(app.hot_mode, || {
            app.persisted_snapshot()
                .and_then(|snapshot| serde_json::to_value(&snapshot).ok())
        });
        Ok(app)
    }

    /// 启动时把持久化的接管配置与 HKCU 实际状态对齐：
    /// - 注册表处于接管态 -> 以注册表为准修正 UI 开关；
    /// - 持久化配置非零但注册表未接管 -> 自动补写，让「打开」真正生效。
    ///
    /// Win+E 没有可写的注册表键，开关只存在代理配置里。任何以
    /// `shell_mask` 为准的路径都必须把这一位同步过去，否则重启后
    /// 资源管理器会照常响应 Win+E，而设置页显示「已接管」。
    fn sync_win_e_agent_config(&self) {
        let want_e = self.shell_mask & 64 != 0;      // BIT_WIN_E
        let want_f = self.shell_mask & 128 != 0;     // BIT_OPEN_FOLDER
        let mut c = crate::pickagent::load_config();
        let mut changed = false;
        if c.take_win_e != want_e { c.take_win_e = want_e; changed = true; }
        if c.take_folder_links != want_f { c.take_folder_links = want_f; changed = true; }
        // 模式三（代理监视）完全由代理实现，模式必须实时同步过去。
        if c.folder_open_mode != self.cfg.folder_open_mode {
            c.folder_open_mode = self.cfg.folder_open_mode;
            changed = true;
        }
        if changed { let _ = crate::pickagent::save_config(&c); }
    }

    /// 常驻代理必须活着的条件：文件选择接管 / Win+E / 应用内打开文件夹
    /// 钩子（bit4/6/7），或「接管文件夹打开」选了模式三（代理监视）。
    fn agent_needed(&self) -> bool {
        self.shell_mask & (16 | 64 | 128) != 0 || self.cfg.folder_open_mode == 3
    }

    fn reconcile_shell_integration(&mut self) {
        // Win+E 的实现在常驻代理里：只要开关是开的，就必须保证代理在跑，
        // 否则用户重启后会发现热键失效（注册表看不出任何异常）。
        let mut want_agent = self.agent_needed();
        let status = crate::loader::shellint_status();
        let applied = status & 0x8000_0000 != 0;
        if applied {
            let mask = status & 0xffff;
            let icons = ((status >> 16) & 0xff) as u8;
            if mask != self.shell_mask || icons != self.shell_icons {
                self.shell_mask = mask;
                self.shell_icons = icons;
            }
            want_agent = self.agent_needed();
            self.shell_applied = status;
            self.shell_pending = false;
            // 旧版「所有文件」会把 exe 和所有第三方 ProgID 的 DefaultIcon
            // 一并改写。该范围已收窄为「只补无图标类型」；apply() 先完整
            // 还原再按新规则重写，启动时跑一次即可清掉旧的全量劫持。
            if icons == 2 && crate::loader::shellint_apply(
                    self.shell_mask, self.shell_icons, self.shell_assoc).is_ok() {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_feedback = Some((true,
                    "已修正图标接管：恢复 exe 与已有图标类型的原图标".into()));
            }
            self.sync_win_e_agent_config();
            if want_agent { crate::pickagent::spawn_agent(); }
            return;
        }
        if self.shell_mask != 0 || self.shell_assoc != 0 || self.shell_icons != 0 {
            if crate::loader::shellint_apply(
                self.shell_mask, self.shell_icons, self.shell_assoc).is_ok() {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_feedback = Some((true, "已恢复上次的系统接管配置".into()));
            } else {
                // 写不进去就把 UI 开关复位，避免「显示已打开却没生效」。
                self.shell_mask = 0;
                self.shell_assoc = 0;
                self.shell_icons = 0;
                self.shell_feedback = Some((false, "上次接管配置未能写入，已复位".into()));
            }
            self.shell_pending = false;
        }
        self.sync_win_e_agent_config();
        if want_agent { crate::pickagent::spawn_agent(); }
    }

    /// 立即写 HKCU，返回是否成功。设置页的开关改动不再需要手动点「应用」。
    fn apply_shell_now(&mut self) -> bool {
        match crate::loader::shellint_apply(
            self.shell_mask, self.shell_icons, self.shell_assoc) {
            Ok(n) => {
                self.shell_applied = crate::loader::shellint_status();
                self.shell_pending = false;
                self.shell_feedback = Some((true, format!("已应用 · 生效 {n} 类接管")));
                // 注册表动词本身不会启动进程：打开总开关后立刻拉起常驻
                // agent，否则用户要等到下次登录才看到效果。
                if self.agent_needed() {
                    crate::pickagent::spawn_agent();
                }
                // Win+E 的实现完全在代理里：把开关同步到代理配置，代理的
                // 1.5s 轮询会即时装上 / 卸下键盘钩子。
                self.sync_win_e_agent_config();
                true
            }
            Err(e) => {
                self.shell_feedback = Some((false, e));
                false
            }
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.id_gen;
        self.id_gen += 1;
        id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tree.pane(self.active_leaf).map(|p| p.tab())
    }

    /// Effective column layout for a directory. Directory overrides are only
    /// persisted for real filesystem paths; virtual pages inherit the default.
    pub fn columns_for_path(&self, path: &std::path::Path) -> ColumnConfig {
        self.dir_columns.get(path).copied().unwrap_or(self.cfg.columns).clamped()
    }

    fn current_columns(&self) -> ColumnConfig {
        self.active_tab()
            .map(|tab| self.columns_for_path(&tab.path))
            .unwrap_or(self.cfg.columns)
            .clamped()
    }

    /// Returns the directory override target when the active page is persistable.
    fn current_column_override(&self) -> Option<std::path::PathBuf> {
        let path = self.active_tab()?.path.clone();
        persistable_path(&path).then_some(path)
    }

    fn store_current_columns(&mut self, next: ColumnConfig) {
        if self.cfg.column_scope == 1 {
            if next != self.cfg.columns {
                self.cfg.columns = next.clamped();
                self.dirty = true;
            }
        } else if let Some(path) = self.current_column_override() {
            if next == self.cfg.columns {
                self.dir_columns.remove(&path);
            } else {
                self.dir_columns.insert(path, next.clamped());
            }
            self.dirty = true;
        }
    }

    fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tree.pane_mut(self.active_leaf).map(|p| p.tab_mut())
    }

    fn entry_is_dir(&self, leaf: u64, path: &Path) -> Option<bool> {
        let tab = self.tree.pane(leaf)?.tab();
        if tab.path == path { return Some(true); }
        tab.view.entries.iter().find(|entry| entry.path == path).map(|entry| entry.is_dir)
    }

    fn selected_paths(&self, leaf: u64) -> Vec<PathBuf> {
        self.tree.pane(leaf)
            .map(|pane| pane.tab().view.selected_entries().into_iter()
                .map(|entry| entry.path).collect())
            .unwrap_or_default()
    }

    fn current_path(&self, leaf: u64) -> Option<PathBuf> {
        self.tree.pane(leaf).map(|pane| pane.tab().path.clone())
    }

    /// One reducer-boundary guard for every action that can hand a path to
    /// filesystem, Shell, OLE, `open`, rename or operation-queue code.
    fn cloud_action_paths(&self, action: &Action) -> Vec<PathBuf> {
        let mut paths = crate::cloud::path::direct_cloud_action_paths(action);
        match action {
            Action::CopySel { leaf } | Action::CutSel { leaf } | Action::DeleteSel { leaf }
            | Action::ShowPropertiesSelected { leaf } => {
                paths.extend(crate::cloud::path::selection_cloud_action_paths(
                    action, &self.selected_paths(*leaf)));
            }
            Action::RenameStart { leaf, path } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(path.clone()
                    .or_else(|| self.rename_path.clone())
                    .or_else(|| selected.into_iter().next()));
            }
            Action::Rename { leaf, .. } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(self.rename_path.clone().or_else(|| selected.into_iter().next()));
            }
            Action::OpenWithCurrent { leaf } => {
                let selected = self.selected_paths(*leaf);
                paths.extend(self.press.context_path.clone()
                    .or_else(|| selected.into_iter().next()));
            }
            Action::NewFolder { leaf } | Action::NewFile { leaf } | Action::NewItem { leaf, .. } => {
                paths.extend(self.current_path(*leaf));
            }
            Action::Paste { leaf } => {
                paths.extend(self.current_path(*leaf));
                paths.extend(self.clipboard.paths.iter().cloned());
            }
            Action::InvokeShellVerb { .. } => {
                paths.extend(self.press.context_paths.iter().cloned());
            }
            Action::OpenWithConfirm => {
                paths.extend(self.open_with.as_ref().map(|dialog| dialog.path.clone()));
            }
            Action::UnlockAndRetryRename => {
                paths.extend(self.rename_error.as_ref().map(|failure| failure.path.clone()));
            }
            Action::RefreshProperties
            | Action::RefreshFileHolders
            | Action::TerminateHolder { .. }
            | Action::ComputeFileHashes
            | Action::OpenCompactPanel
            | Action::CompactRescan
            | Action::CompactStart
            | Action::CompactDecompress => {
                paths.push(self.properties_active.clone());
            }
            Action::PickVerifyFile => {
                paths.extend(self.verify.as_ref().map(|state| state.path.clone()));
            }
            Action::SetFormatOption { .. } => {
                paths.extend(self.format_dialog.as_ref().map(|state| state.path.clone()));
            }
            Action::ReaderSaveNow
            | Action::ReaderInsert(_)
            | Action::ReaderWrap { .. }
            | Action::SetReaderView(_)
            | Action::SetReaderEdit(_)
            | Action::ReaderClipboard(_)
            | Action::ReaderInlineChange(_)
            | Action::ApplyReaderInline(_)
            | Action::ReaderExport(_) => {
                paths.extend(self.reader_doc.as_ref().map(|doc| doc.path.clone()));
            }
            _ => {}
        }
        paths.retain(|path| crate::cloud::path::cloud_namespace_candidate(path));
        paths
    }

    fn reject_cloud_local_operation(&mut self, ctx: &Context, paths: &[PathBuf]) -> bool {
        let Some(message) = crate::cloud::path::local_operation_denial(paths) else {
            return false;
        };
        self.ops.push_msg(message.into(), true);
        self.dirty = true;
        ctx.request_repaint();
        true
    }

    fn split_target(&self, leaf: u64, path: &Path) -> crate::cloud::path::SplitPathPlan {
        let cloud = crate::cloud::path::cloud_namespace_candidate(path);
        let entry_is_dir = self.entry_is_dir(leaf, path);
        let local_is_dir = !cloud && path.is_dir();
        crate::cloud::path::split_path_plan(
            path,
            entry_is_dir,
            local_is_dir,
            !cloud && crate::ui::opens_in_app(path),
        )
    }

    fn start_load(&mut self, leaf: u64, idx: usize) {
        let (tab_id, path, hidden, system) = {
            let Some(p) = self.tree.pane(leaf) else { return; };
            let Some(t) = p.tabs.get(idx) else { return; };
            (t.id, t.path.clone(), t.show_hidden, t.show_system)
        };
        if crate::cloud::path::malformed_cloud_namespace(&path) {
            self.ops.push_msg(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
            self.dirty = true;
            return;
        }
        // 阅读器虚拟页不进文件系统枚举器，内容由 reader_decode 提供。
        // 会话恢复、切换到已有标签、关闭其他标签都会走这里；必须重新解码，
        // 否则恢复出来的阅读器标签会停留在「无法读取该文件」的空页面。
        if let Some(src) = reader_source(&path) {
            self.load_reader_doc(&src);
            return;
        }
        // 压缩包虚拟页不进文件系统枚举器：条目直接由插件的 list 提供。
        if let Some((src, inner)) = archive_source(&path) {
            if let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx)) {
                t.view.begin_load(u64::MAX);
                t.view.path = path.clone();
            }
            self.load_archive_view(leaf, &src, &inner);
            return;
        }
        // 便携设备虚拟页：会话恢复 / 切换标签同样要重新枚举。
        if let Some((name, id, inner)) = device_source(&path) {
            self.load_device_view(leaf, &path, &name, &id, &inner);
            return;
        }
        if is_cloud_listing_path(&path) {
            self.start_cloud_load(leaf, idx);
            return;
        }
        if is_tasks(&path) {
            crate::procman::refresh(true);
            crate::sysmon::refresh(true);
            crate::sysservices::refresh(true);
            crate::sysconnections::refresh(true);
            crate::taskhistory::sample();
            return;
        }
        let gen = self.enums.start(tab_id, path.clone(), hidden, system);
        if let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx)) {
            t.view.begin_load(gen);
            t.view.path = path.clone();
        }
        // Re-baseline the watcher: a reload we issued ourselves must never be
        // detected as an external change on the next 1.2 s poll.
        self.rebaseline_watch(tab_id);
    }

    fn rebaseline_watch(&mut self, tab_id: u64) {
        reset_watch_baseline(
            tab_id,
            &mut self.watch_stamps,
            &mut self.watch_pending,
            &mut self.watch_inflight,
        );
        let Some((leaf, idx)) = find_tab(&self.tree, tab_id) else { return };
        let Some((path, generation)) = self.tree.pane(leaf)
            .and_then(|pane| pane.tabs.get(idx))
            .map(|tab| (tab.path.clone(), tab.view.generation))
        else { return };
        if !filesystem_watch_allowed(&path) { return; }
        // Do not wait for the next 1.2 s poll: queue a baseline immediately so
        // the post-reload directory state is recorded without scheduling a
        // refresh. A failed send simply falls back to first-sighting baseline.
        if self.watch_tx.send((tab_id, path, generation, true, true)).is_ok() {
            self.watch_inflight.insert(tab_id, generation);
        }
    }

    /// 把压缩包条目映射成一层只读的虚拟目录视图。
    /// 只展开当前 `inner` 前缀的直接子项，子目录折叠成一个 Folder 条目，
    /// 因此大压缩包也只需要一次 list，不会随层级增长重复解压。
    fn load_archive_view(&mut self, leaf: u64, src: &Path, inner: &str) {
        let (entries, error) = match crate::loader::archive_list(src) {
            Some(json) => {
                let names: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
                // 完整条目表 -> 当前层（或递归平铺）的唯一条目集合。
                // 显式目录条目与由子路径推导出的目录在这里合并成一行。
                let layered = archive_view(&names, inner, self.archive_flat, MAX_ENTRIES);
                // 很多包把全部内容套在一个同名根目录下（GitHub 的 zip、
                // 交付包等）。逐层模式下顶层就只剩一行，看起来像「包里只有
                // 一个文件」。只在根层且恰好只有这一个目录时自动平铺，
                // 不改 tab 路径与面包屑，条目的 rel 仍是完整路径。
                let items = if !self.archive_flat && inner.is_empty()
                    && layered.len() == 1 && layered[0].is_dir {
                    archive_view(&names, inner, true, MAX_ENTRIES)
                } else { layered };
                let mut out: Vec<Entry> = Vec::with_capacity(items.len());
                for it in items {
                    out.push(Entry {
                        name: it.name.clone(),
                        kind: classify(&PathBuf::from(&it.name), it.is_dir),
                        path: archive_at(src, &it.rel),
                        is_dir: it.is_dir,
                        size: 0,
                        modified: 0,
                        attributes: 0,
                    });
                }
                let err = if names.is_empty() {
                    Some("压缩包内没有可用条目".to_owned())
                } else if out.is_empty() {
                    Some("这一层是空的，可用「展开全部」查看包内所有内容".to_owned())
                } else { None };
                (out, err)
            }
            None => (Vec::new(),
                     Some("无法读取压缩包内容；私有格式请在 设置 > 插件 指定 7-Zip 路径".to_owned())),
        };
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            t.view.push_batch(entries);
            t.view.reindex();
            t.view.complete = true;
            t.view.error = error;
            t.view.dirty = true;
        }
    }

    /// 便携设备虚拟页：Shell 命名空间枚举可能耗时数秒（MTP 传输），必须
    /// 放在后台线程；完成后由 `poll_device_jobs` 填进对应标签的视图。
    fn load_device_view(&mut self, leaf: u64, path: &Path,
                        _name: &str, id: &str, inner: &str) {
        let Some(tab_id) = self.tree.pane(leaf).map(|p| p.tab().id) else { return; };
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            // 不写 error：view.complete=false 时列表自己会画加载态，
            // 写进 error 会被渲染成「无法读取目录：…」。
            t.view.begin_load(u64::MAX);
            t.view.path = path.to_path_buf();
        }
        let slot = Arc::new(Mutex::new(None));
        self.device_jobs.insert(tab_id, (path.to_path_buf(), slot.clone()));
        let (dname, did, drel) = (_name.to_owned(), id.to_owned(), inner.to_owned());
        let _ = std::thread::Builder::new()
            .name("zenfile-device-list".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let r = crate::portable::list(&dname, &did, &drel);
                if let Ok(mut g) = slot.lock() { *g = Some(r); }
            });
    }

    /// 云盘虚拟页：Provider 列表在独立worker中读取，避免网络请求阻塞UI。
    fn start_cloud_load(&mut self, leaf: u64, idx: usize) {
        let Some((tab_id, path)) = self
            .tree
            .pane(leaf)
            .and_then(|pane| pane.tabs.get(idx))
            .map(|tab| (tab.id, tab.path.clone()))
        else {
            return;
        };
        self.cloud_generation = self.cloud_generation.wrapping_add(1);
        let generation = self.cloud_generation;
        if let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx)) {
            tab.view.begin_load(generation);
            tab.view.path = path.clone();
        }
        match crate::cloud::listing::spawn_list(
            Arc::clone(&self.cloud),
            tab_id,
            generation,
            path,
        ) {
            Ok(job) => {
                self.cloud_jobs.insert(tab_id, job);
            }
            Err(error) => {
                if let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx)) {
                    tab.view.complete = true;
                    tab.view.error = Some(format!("无法读取云盘：{error}"));
                    tab.view.dirty = true;
                }
                self.dirty = true;
            }
        }
    }

    /// 回收已完成的云盘列表；路径或任一代号不匹配时丢弃过期结果。
    fn poll_cloud_jobs(&mut self, ctx: &Context) {
        if !self.cloud_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let mut done = Vec::new();
        for (tab_id, job) in std::mem::take(&mut self.cloud_jobs) {
            let result = job.slot.lock().ok().and_then(|mut slot| slot.take());
            if let Some(result) = result {
                done.push((job, result));
            } else {
                self.cloud_jobs.insert(tab_id, job);
            }
        }
        for (job, result) in done {
            let Some((leaf, idx)) = find_tab(&self.tree, job.tab_id) else {
                continue;
            };
            let Some(tab) = self.tree.pane_mut(leaf).and_then(|pane| pane.tabs.get_mut(idx))
            else {
                continue;
            };
            if !crate::cloud::listing::accept_list_result(
                &tab.path,
                tab.view.generation,
                &job.path,
                job.generation,
            ) {
                continue;
            }
            match result {
                Ok(entries) => {
                    #[cfg(debug_assertions)]
                    let entries = if job.path == cloud_root() {
                        let mut entries = entries;
                        entries.push(Entry {
                            name: "mock（调试）".into(),
                            path: cloud_provider_root("mock").unwrap_or_default(),
                            is_dir: true,
                            size: 0,
                            modified: 0,
                            kind: classify(Path::new("mock"), true),
                            attributes: 0,
                        });
                        entries
                    } else {
                        entries
                    };
                    let empty = entries.is_empty();
                    tab.view.push_batch(entries);
                    tab.view.reindex();
                    tab.view.complete = true;
                    tab.view.error = if empty { Some("该目录为空".into()) } else { None };
                    tab.view.dirty = true;
                }
                Err(error) => {
                    let expired = matches!(error, crate::cloud::CloudError::AuthExpired);
                    tab.view.complete = true;
                    tab.view.error = Some(if expired {
                        "请先登录云盘账号".into()
                    } else {
                        format!("无法读取云盘：{error}")
                    });
                    tab.view.dirty = true;
                    if expired {
                        if let Some((provider, _)) = cloud_source(&job.path) {
                            self.cloud_ui.open_provider(&provider);
                        }
                    }
                }
            }
            self.dirty = true;
            ctx.request_repaint();
        }
    }

    fn cloud_provider_ids() -> Vec<String> {
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut ids: Vec<String> = crate::cloud::PROVIDERS
            .iter()
            .map(|descriptor| descriptor.id.to_owned())
            .collect();
        #[cfg(debug_assertions)]
        ids.push("mock".to_owned());
        ids
    }

    /// Account display is disk-backed (DPAPI). Load it only when the cloud
    /// settings page is opened, and never on the UI thread.
    fn ensure_cloud_accounts_loaded(&mut self, ctx: &Context) {
        let cloud_settings_open = self
            .tree
            .pane(self.active_leaf)
            .map(|pane| is_settings(&pane.tab().path))
            .unwrap_or(false)
            && self.settings_section == crate::ui::SEC_CLOUD;
        if !cloud_settings_open || self.cloud_accounts_started {
            return;
        }
        self.cloud_accounts_started = true;
        for state in self.cloud_accounts.values_mut() {
            *state = crate::cloud::ui::CloudAccountState::Loading;
        }
        self.cloud_accounts_job = Some(crate::cloud::ui::spawn_account_load(
            Arc::clone(&self.cloud),
            Self::cloud_provider_ids(),
        ));
        ctx.request_repaint();
    }

    fn poll_cloud_accounts(&mut self, ctx: &Context) {
        if self.cloud_accounts_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let result = self
            .cloud_accounts_job
            .as_ref()
            .and_then(|job| job.slot.lock().ok().and_then(|mut slot| slot.take()));
        let Some(result) = result else {
            return;
        };
        self.cloud_accounts_job = None;
        match result {
            Ok(accounts) => {
                for (provider, account) in accounts {
                    let state = match account {
                        Ok(Some(account)) => crate::cloud::ui::CloudAccountState::LoggedIn(
                            sanitize_cloud_account(&account),
                        ),
                        Ok(None) => crate::cloud::ui::CloudAccountState::LoggedOut,
                        Err(_) => crate::cloud::ui::CloudAccountState::Failed,
                    };
                    self.cloud_accounts.insert(provider, state);
                }
            }
            Err(_) => {
                for state in self.cloud_accounts.values_mut() {
                    *state = crate::cloud::ui::CloudAccountState::Failed;
                }
            }
        }
        ctx.request_repaint();
    }

    fn poll_cloud_login(&mut self, ctx: &Context) {
        let Some(result) = self.cloud_ui.poll() else {
            return;
        };
        if let Ok(session) = result {
            let provider = session.provider.clone();
            if !crate::cloud::ui::is_known_provider(&provider) {
                crate::notify::push("云盘登录返回了未知账号".into(), true);
                ctx.request_repaint();
                return;
            }
            self.cloud_accounts.insert(
                provider.clone(),
                crate::cloud::ui::CloudAccountState::LoggedIn(sanitize_cloud_account(
                    &session.account,
                )),
            );
            self.cloud_store_job = Some(crate::cloud::ui::spawn_store_session(
                Arc::clone(&self.cloud),
                session,
            ));
        }
        ctx.request_repaint();
    }

    fn poll_cloud_session_jobs(&mut self, ctx: &Context) {
        if self.cloud_store_job.is_some() || !self.cloud_logout_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let mut changed = false;
        let stored = self
            .cloud_store_job
            .as_ref()
            .and_then(|job| job.slot.lock().ok().and_then(|mut slot| slot.take()));
        if let Some(result) = stored {
            changed = true;
            let job = self.cloud_store_job.take().expect("store job was present");
            match result {
                Ok(()) => {
                    if let Some(root) = cloud_provider_root(&job.provider) {
                        self.apply_one(
                            ctx,
                            Action::Navigate {
                                leaf: self.active_leaf,
                                path: root,
                            },
                        );
                    }
                }
                Err(error) => {
                    self.cloud_accounts.insert(
                        job.provider,
                        crate::cloud::ui::CloudAccountState::Failed,
                    );
                    crate::notify::push(
                        format!("云盘登录成功，但本机账号保存失败：{error}"),
                        true,
                    );
                }
            }
        }

        let mut completed = Vec::new();
        for (provider, job) in &self.cloud_logout_jobs {
            if let Some(result) = job.slot.lock().ok().and_then(|mut slot| slot.take()) {
                completed.push((provider.clone(), result));
            }
        }
        for (provider, result) in completed {
            changed = true;
            self.cloud_logout_jobs.remove(&provider);
            match result {
                Ok(()) => {
                    self.cloud_accounts.insert(
                        provider,
                        crate::cloud::ui::CloudAccountState::LoggedOut,
                    );
                }
                Err(_) => {
                    self.cloud_accounts.insert(
                        provider.clone(),
                        crate::cloud::ui::CloudAccountState::Failed,
                    );
                    crate::notify::push("退出云盘账号失败，请重试".into(), true);
                }
            }
        }
        if changed {
            ctx.request_repaint();
        }
    }

    fn clear_provider_cloud_state(&mut self, provider: &str) {
        self.cloud_jobs.retain(|_, job| {
            cloud_source(&job.path)
                .as_ref()
                .map(|(id, _)| id.as_str() != provider)
                .unwrap_or(true)
        });
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        for leaf in leaves {
            let Some(pane) = self.tree.pane_mut(leaf) else {
                continue;
            };
            for tab in &mut pane.tabs {
                let same_provider = cloud_source(&tab.path)
                    .as_ref()
                    .map(|(id, _)| id.as_str() == provider)
                    .unwrap_or(false);
                if same_provider {
                    tab.view.begin_load(0);
                    tab.view.complete = true;
                    tab.view.error = Some("账号已退出，请重新登录".into());
                    tab.view.dirty = true;
                }
            }
        }
    }

    /// 把已完成的设备枚举结果写入对应标签，并驱动一次重绘。
    fn poll_device_jobs(&mut self, ctx: &Context) {
        // MTP 枚举可能在数秒后返回；只要还有任务在跑就保持重绘，否则结果
        // 会一直停在后台槽里，界面永远显示「正在读取」。
        if !self.device_jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        let done: Vec<(u64, PathBuf, crate::portable::ListResult)> = self.device_jobs
            .iter()
            .filter_map(|(id, (path, slot))| {
                slot.lock().ok().and_then(|mut g| g.take())
                    .map(|r| (*id, path.clone(), r))
            })
            .collect();
        for (tab_id, _, _) in &done { self.device_jobs.remove(tab_id); }
        for (tab_id, path, result) in done {
            let Some((leaf, idx)) = find_tab(&self.tree, tab_id) else { continue; };
            let Some(t) = self.tree.pane_mut(leaf).and_then(|p| p.tabs.get_mut(idx))
                else { continue; };
            if t.path != path { continue; }   // 用户已导航走，丢弃过期结果
            match result {
                Ok(items) => {
                    let entries: Vec<Entry> = items.into_iter().map(|it| Entry {
                        name: it.name.clone(),
                        kind: classify(&PathBuf::from(&it.name), it.is_dir),
                        path: if it.is_dir { device_child(&path, &it.name) }
                              else {
                                  let (n, d, inner) = device_source(&path)
                                      .unwrap_or_default();
                                  let rel = if inner.is_empty() { it.name.clone() }
                                            else { format!("{inner}/{}", it.name) };
                                  device_at(&n, &d, &rel)
                              },
                        is_dir: it.is_dir,
                        size: it.size,
                        modified: 0,
                        attributes: 0,
                    }).collect();
                    let empty = entries.is_empty();
                    t.view.push_batch(entries);
                    t.view.reindex();
                    t.view.complete = true;
                    t.view.error = if empty { Some("该目录为空，或设备未授权访问".into()) }
                                   else { None };
                    t.view.dirty = true;
                }
                Err(e) => {
                    t.view.complete = true;
                    t.view.error = Some(e);
                    t.view.dirty = true;
                }
            }
            self.dirty = true;
            ctx.request_repaint();
        }
    }

    // -----------------------------------------------------------------------
    // zenfile.index：全盘文件名索引
    // -----------------------------------------------------------------------

    fn index_plugin_enabled(&self) -> bool {
        crate::loader::index_available()
            && self.plugin_registry.is_enabled("zenfile.index")
            && self.plugin_str("zenfile.index", "enabled", "1") != "0"
    }

    /// 把插件页里的全部设置一次性下发给 DLL（启动 / reload 后调用）。
    fn push_index_settings(&self) {
        if !crate::loader::index_available() { return; }
        let pairs: Vec<(String, String)> = self.plugin_registry.all_manifests().iter()
            .find(|m| m.id == "zenfile.index")
            .map(|m| m.settings.iter()
                 .map(|x| (x.key.clone(), x.value.clone())).collect())
            .unwrap_or_default();
        crate::loader::index_push_settings(&pairs);
    }

    /// 把「已删除文件恢复」插件设置即时下发给 DLL。
    fn sync_recovery_plugin(&self) {
        if !crate::loader::recovery_available() { return; }
        let pairs: Vec<(String, String)> = self.plugin_registry.all_manifests().iter()
            .find(|m| m.id == "zenfile.recovery")
            .map(|m| m.settings.iter()
                 .map(|x| (x.key.clone(), x.value.clone())).collect())
            .unwrap_or_default();
        crate::loader::recovery_push_settings(&pairs);
    }

    fn refresh_index_status(&mut self) {
        // 状态字符串变了（尤其 scanning→ready）就必须重取子项统计，否则列表里
        // 的扫光永远变不成实心霓虹条；顺手清掉「已取过」标记强制刷一次。
        let was_scanning = index_status_state(&self.index_status) == "scanning";
        let Some(v) = crate::loader::index_status() else { return };
        // 插件本帧拿不到锁（`state:"busy"`）—— 「暂时不知道」不是「变了」：
        //   * 不覆盖 `self.index_status`，界面保持上一帧的状态卡文案与霓虹条；
        //   * 不动 `index_status_at`，下一帧（16 ms 后）立刻重试，而不是再等
        //     500 ms；也不会触发下面的 `index_dir_seen.clear()` —— 那一清
        //     会让整页霓虹条重新长一遍，也就是肉眼可见的闪烁。
        if !merge_index_status(&mut self.index_status, &v) { return; }
        self.index_status_at = Instant::now();
        if (index_status_state(&self.index_status) == "scanning") != was_scanning {
            self.index_dir_seen.clear();
            self.index_dir_stats_at = Instant::now() - Duration::from_secs(10);
        }
    }

    /// 当前标签所在目录；虚拟页（本机 / 回收站 / 阅读器 / 压缩包 …）返回 None。
    fn active_index_dir(&self) -> Option<PathBuf> {
        let path = self.tree.pane(self.active_leaf).map(|p| p.tab().path.clone())?;
        if is_virtual(&path) { None } else { Some(path) }
    }

    /// 取一个目录的子项统计。ABI 缺符号 / 调用失败返回 false（调用方据此
    /// 保持旧画法）。写入的是有界 LRU 缓存：最多 `INDEX_DIR_CACHE_MAX` 个目录、
    /// 总估算占用 ≤ `INDEX_DIR_CACHE_BYTES`。
    ///
    /// 插件报 `state:"busy"`（本帧拿不到 `db` 读锁）时同样返回 false，且
    /// **不覆盖已有数据**：
    ///   * 这个目录之前取到过 —— 整条缓存原封不动，霓虹条 / 扫光都不动；
    ///   * 从没取到过 —— 塞一条「索引中」（`missing_state = 1`）占位，
    ///     列表画扫光。关键是不能让 `missing_state` 落成 2（未收录）：
    ///     「暂时不知道」被画成「这个文件没被索引」正是之前闪烁的根源。
    fn fetch_index_dir_stats(&mut self, dir: &Path) -> bool {
        if !crate::loader::index_dir_stats_available() { return false; }
        let Some(js) = crate::loader::index_dir_stats(&dir.to_string_lossy()) else {
            return false;
        };
        if index_is_busy(&js) {
            // 有真数据就完全保持上一帧（霓虹条、体积条都不动）；没数据才占位。
            if let Some(mut stats) = busy_placeholder(self.index_dir_stats.get(dir)) {
                self.index_dir_used = self.index_dir_used.wrapping_add(1);
                stats.used = self.index_dir_used;
                stats.children = empty_index_children();
                self.index_dir_stats.insert(dir.to_path_buf(), stats);
                trim_index_dir_cache(&mut self.index_dir_stats);
                // 让补取通道接手（`pick_index_dir_retry` 仍按 400 ms 节流，
                // 所以这不会变成逐帧跨 FFI）。
                self.index_dir_retry.remove(dir);
            }
            // 让「扫描进行中每 ~700 ms 重取一次」的闸门立刻到期，尽快重试。
            self.index_dir_stats_at =
                Instant::now() - Duration::from_millis(INDEX_DIR_REFRESH_MS + 1);
            return false;
        }
        let mut stats = parse_index_dir_stats(&js);
        self.index_dir_used = self.index_dir_used.wrapping_add(1);
        stats.used = self.index_dir_used;
        self.index_dir_stats.insert(dir.to_path_buf(), stats);
        // 有界：逛过的目录再多也只留最近用过的 8 个、且总估算字节不超过
        // `INDEX_DIR_CACHE_BYTES`，绝不随目录数 / 目录大小增长。
        trim_index_dir_cache(&mut self.index_dir_stats);
        self.index_dir_stats_at = Instant::now();
        true
    }

    /// 目录列表有推进时调用（`enums.pump` / `reindex_dirty` 之后）。只有
    /// 「某个标签的枚举刚完成」「换了目录」或「扫描进行中且距上次 ≥~700ms」
    /// 才跨 FFI —— 逐帧调用会把绘制线程拖死。
    fn refresh_index_dir_stats(&mut self) {
        // 索引未启用 / ABI 缺符号：完全不做，列表保持旧的纯文件大小条。
        if !self.index_plugin_enabled() { return; }
        if !crate::loader::index_dir_stats_available() { return; }
        let mut want: Vec<(u64, PathBuf, usize)> = Vec::new();
        let mut live: HashSet<u64> = HashSet::new();
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        for leaf in leaves {
            let Some(pane) = self.tree.pane(leaf) else { continue };
            for tab in pane.tabs.iter() {
                // 只取「枚举已经结束」的真实目录：虚拟页没有文件系统子项。
                if !tab.view.complete || is_virtual(&tab.path) { continue; }
                live.insert(tab.id);
                // 常见情况（已经取过、条目数没变）不克隆路径，逐帧零分配。
                let fresh = self.index_dir_seen.get(&tab.id)
                    .map(|(p, n)| *n == tab.view.entries.len() && *p == tab.path)
                    .unwrap_or(false);
                if !fresh {
                    want.push((tab.id, tab.path.clone(), tab.view.entries.len()));
                }
            }
        }
        // 关掉 / 换掉的标签不再需要「已取过」标记。
        self.index_dir_seen.retain(|id, _| live.contains(id));
        // 一帧最多取两个目录：切标签只是偶尔的事，一次打太多 FFI 会掉帧。
        want.truncate(2);
        let mut fetched = 0usize;
        for (tab_id, dir, len) in want {
            // 无论取没取到都记下「已处理」，否则 ABI 异常时会逐帧重试。
            self.fetch_index_dir_stats(&dir);
            self.index_dir_seen.insert(tab_id, (dir, len));
            fetched += 1;
        }
        // 扫描进行中：当前可见目录最多每 ~700ms 重取一次，扫光才能及时变成
        // 实心霓虹条；扫描一停就不再取（状态变化由 refresh_index_status 触发）。
        if index_status_state(&self.index_status) == "scanning"
            && self.index_dir_stats_at.elapsed() >= Duration::from_millis(INDEX_DIR_REFRESH_MS)
        {
            if let Some(dir) = self.active_index_dir() {
                self.fetch_index_dir_stats(&dir);
                fetched += 1;
            }
        }
        // 缓存被**淘汰**（条数上限 / 字节预算）后，`index_dir_seen` 仍认为这个
        // 标签「已取过」，于是列表会一直「没有数据」（霓虹条 / 扫光消失），直到
        // 用户换目录。这里补一次：每帧最多一个 FFI、同一目录 400 ms 内最多一次，
        // 且只在本次没有别的取数动作时才发起（见 `pick_index_dir_retry`）。
        // 候选只取**各栏当前正在显示的目录**（`pane.tab()`）：背景标签的目录
        // 不值得占用这个额度，切过去时主循环自然会取。
        if fetched == 0 {
            let mut owed: Vec<PathBuf> = Vec::new();
            let mut leaves = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            for leaf in leaves {
                let Some(pane) = self.tree.pane(leaf) else { continue };
                let tab = pane.tab();
                if !tab.view.complete || is_virtual(&tab.path) { continue; }
                // 「欠着数据」= 没有条目，或者只有一条 busy 占位（插件上次
                // 拿不到锁）。真数据（`busy == false`）一律跳过。
                if self.index_dir_stats.get(&tab.path).map_or(false, |s| !s.busy) {
                    continue;
                }
                owed.push(tab.path.clone());
            }
            // 只留前两个候选：真正的「每帧最多一个」由 `pick_index_dir_retry`
            // 保证，这里只是别为了一屏窗格克隆一串路径。
            owed.truncate(2);
            let now = Instant::now();
            if let Some(dir) = pick_index_dir_retry(&owed, &mut self.index_dir_retry, now) {
                self.fetch_index_dir_stats(&dir);
            }
        }
    }

    /// 每帧原地重建「标签 id → 该标签当前目录的索引快照」。
    ///
    /// `Draw` 里的列表按**栏位自己的** `tab.id` 取表，分屏两栏才不会互相拿到
    /// 对面目录的名字表。原地 `clear` + `insert` 复用 HashMap 容量；每个值只是
    /// `Arc` 引用计数克隆 + 两个小字段，所以重建成本是「标签数」级、零堆分配。
    fn rebuild_index_pane_view(&mut self) {
        let mut leaves = Vec::new();
        self.tree.leaf_ids(&mut leaves);
        self.index_pane_view.clear();
        for leaf in leaves {
            let Some(pane) = self.tree.pane(leaf) else { continue };
            // 只铺**这一栏正在显示的那个标签**：绘制时用的就是 `pane.tab()`
            // 的 id，背景标签这一帧根本不会被画（切过去时下一帧自然就铺上）。
            let tab = pane.tab();
            // 虚拟页（本机 / 回收站 / 阅读器 / 压缩包 …）没有文件系统子项。
            if is_virtual(&tab.path) { continue; }
            // 缺数据时按「未收录」：画法与「没有索引数据」一致，等补取
            // 成功再变成真数据，中途不会闪成别的状态。
            let stats = index_pane_entry(self.index_dir_stats.get(&tab.path));
            self.index_pane_view.insert(tab.id, stats);
        }
    }

    /// 状态栏「该目录条目过多，索引状态只覆盖前 N 项」提示。
    ///
    /// 返回**这一帧是否仍然截断**，`Draw` 拿它当 `anim::fade` 的目标：成立时
    /// 淡入，取消后淡出。文本本身在取消后再留 `INDEX_TRUNC_LINGER_MS`，否则
    /// 淡出走不完就会被清成空串。
    fn poll_index_trunc_note(&mut self) -> bool {
        let now = Instant::now();
        if let Some(text) = self.index_trunc_note_now() {
            self.index_trunc_note = text;
            self.index_trunc_at = now;
            return true;
        }
        if now.saturating_duration_since(self.index_trunc_at)
            >= Duration::from_millis(INDEX_TRUNC_LINGER_MS)
        {
            self.index_trunc_note.clear();
        }
        false
    }

    /// 当前可见目录被插件截断时的那句提示（`None` = 不需要提示）。
    fn index_trunc_note_now(&self) -> Option<String> {
        if !self.index_plugin_enabled() { return None; }
        let dir = self.active_index_dir()?;
        let stats = self.index_dir_stats.get(&dir)?;
        // 空表 + 截断标记没有信息量（连「前几项」都数不出来）。
        if !stats.truncated || stats.children.is_empty() { return None; }
        Some(format!("索引状态只覆盖该目录前 {} 项", stats.children.len()))
    }

    /// 启动：读回持久化的插件设置，加载快照，并按 auto_rebuild 后台重建。
    fn init_index_plugin(&mut self) {
        self.push_index_settings();
        self.refresh_index_status();
        if !self.index_plugin_enabled() { return; }
        let global = self.plugin_str("zenfile.index", "default_global", "0") == "1";
        self.index_mode = global;
        // 只有快照缺失或超过重建间隔时才在启动时扫描：否则每次启动都全盘
        // 重扫，既拖慢冷启动又反复占用磁盘。
        let loaded = crate::loader::index_load();
        self.refresh_index_status();
        let (interval, built_ms) =
            serde_json::from_str::<serde_json::Value>(&self.index_status)
                .map(|v| (
                    v["interval_min"].as_u64().unwrap_or(0),
                    v["built_ms"].as_u64().unwrap_or(0),
                )).unwrap_or((0, 0));
        let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64).unwrap_or(0);
        let stale = interval > 0 && now.saturating_sub(built_ms) > interval * 60_000;
        let auto = self.plugin_str("zenfile.index", "auto_rebuild", "1") != "0";
        // 启动重建只看 `auto_rebuild`，**不**套空闲/时间段两道门：冷启动时索引进
        // 内存是「补齐缺失的快照」，不是用户正在用电脑时的后台重扫。启动之后
        // 周期性的后台重建一律由 `tick_index` 的三道门（周期 / 空闲 / 时间段）
        // 共同把关。
        if auto && (loaded <= 0 || stale) {
            let _ = crate::loader::index_rebuild();
            self.index_build_at = Instant::now();
            self.refresh_index_status();
        }
    }

    /// 插件被禁用 / 卸载 / 恢复后重新对齐：停用即取消扫描并退出全盘模式。
    fn sync_index_plugin(&mut self) {
        self.push_index_settings();
        let ok = self.index_plugin_enabled();
        if !ok {
            crate::loader::index_cancel();
            // cancel() 只停扫描线程，索引表仍常驻；必须显式释放，
            // 否则设置页关掉插件后内存占用纹丝不动。
            crate::loader::index_release();
            if self.index_mode {
                self.index_mode = false;
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            // 停用期间门控参数可能被改过（重置默认、重新加载设置）；把签名清空，
            // 重新启用时必然按「参数刚变」处理，空闲起点从那一刻重新计时。
            self.index_gate_sig = None;
        } else {
            // 插件重新加载（`reload_plugins` 会走到这里）可能带来一份新读出的
            // 门控设置，也可能是「禁用 → 启用」这条边；两种情况都把空闲起点
            // 重置到现在，否则旧时间戳会让下一帧立刻通过空闲门 → 立刻全盘重建。
            self.reset_index_idle();
            // `state:"busy"`（插件本帧拿不到锁）**不是**「没就绪」：这时去
            // `index_load()` 会在 UI 线程上白读一遍 26 MB 快照，还可能把刚清空
            // 掉的索引又装回来。拿不准就跳过，下一次 `refresh_index_status`
            // 拿到真实状态后再说。
            if let Some(s) = crate::loader::index_status() {
                if !index_is_busy(&s) && !s.contains("\"state\":\"ready\"") {
                    let _ = crate::loader::index_load();
                }
            }
        }
        self.refresh_index_status();
    }

    /// 设置页「索引」分区里那些**只有宿主能做**的按钮。
    ///
    /// UI 通过 `Action::SetPluginSetting { plugin: "zenfile.index",
    /// key: "__index/<op>" }` 发命令（见 `apply_one` 里的前缀拦截）。
    /// * `add_root_dir` / `add_root_file`：**非阻塞**拉起 `filepicker` 选择器，
    ///   选中后追加进 `roots`（见 `start_index_pick`）；
    /// * `cancel`：停止后台扫描（索引表仍在，搜索照常可用）；
    /// * `release`：停止扫描并释放常驻的索引表 / 全盘模式。
    ///
    /// 手动按钮不受任何自动重建门控限制——用户点了就执行。
    fn index_command(&mut self, op: &str, _value: &str) {
        match op {
            "add_root_dir" => self.start_index_pick(true),
            "add_root_file" => self.start_index_pick(false),
            "cancel" => {
                crate::loader::index_cancel();
                self.refresh_index_status();
            }
            "release" => {
                crate::loader::index_cancel();
                crate::loader::index_release();
                if self.index_mode {
                    self.index_mode = false;
                    let leaf = self.active_leaf;
                    self.spawn_recursive(leaf);
                }
                self.refresh_index_status();
            }
            _ => {}
        }
    }

    /// 把一条路径追加进 `roots`（插件按 `;` 拆分，单个文件也算一个根）。
    /// 返回 true 表示确实新增并触发了重建；false = 已经在范围里。
    fn index_push_root(&mut self, path: &Path) -> bool {
        let current = self.plugin_str("zenfile.index", "roots", "");
        let add = path.display().to_string();
        let Some(next) = push_root_unique(&current, &add) else { return false };
        self.index_write_roots(&next);
        true
    }

    /// 写一条索引页的页内提示（不弹阻塞框）。
    fn index_note(&mut self, text: impl Into<String>, ok: bool) {
        self.index_notice = Some((text.into(), Instant::now(), ok));
    }

    // -----------------------------------------------------------------------
    // 索引页的两个「点了就卡死」缺陷（真机验证抓到）→ 全改成后台线程 + 每帧轮询
    // -----------------------------------------------------------------------

    /// 发起一次**非阻塞**选择器请求（索引页「添加文件夹 / 添加文件」）。
    ///
    /// 根因回顾：旧代码在这里同步调 `pick_sync`，它是一个
    /// `while … sleep(40ms)` 的轮询循环（最长 600 s），跑在 `App::update`
    /// 里 → winit 消息循环停摆 → 主窗口「(未响应)」，而被这个僵死前台窗口
    /// 拉起来的独立选择器进程也拿不到输入焦点，两个窗口一起死。
    ///
    /// 现在：`pick_async` 只在工作线程里等，UI 立刻返回。
    fn start_index_pick(&mut self, folder: bool) {
        // 已经有一个选择器在等结果：不叠加（第二次点击直接忽略）。
        if self.index_pick.is_some() { return; }
        let title = if folder {
            "选择要加入索引范围的文件夹"
        } else {
            "选择要加入索引范围的文件"
        };
        match crate::filepicker::pick_async(None, &[], title, folder) {
            Some(job) => {
                self.index_pick = Some(IndexPick { folder, job, at: Instant::now() });
                // 新请求开始：清掉上一次的结果提示，避免新旧提示并排闪。
                self.index_notice = None;
            }
            None => self.index_note("选择器无法启动（找不到 ZenFile.exe）", false),
        }
    }

    /// 发起一次**非阻塞**清空（索引页「清空索引」）。
    ///
    /// 根因回顾：旧代码在 `App::update` 里同步调 `loader::index_clear()`，
    /// 插件侧 `clear()` 要拿 `db` 写锁（并释放整份旧索引）、删快照文件、
    /// 再拿 `prog` 锁；任一处等待都直接停住 UI 线程，而且没有任何超时或反馈。
    /// 现在工作线程去做，UI 只显示「正在清空…」（带动效），结果经 mpsc 回投。
    ///
    /// 回读判定（`index_clear_verdict`）在工作线程里做，所以插件刚清空完、
    /// 正好有人占着锁而回报 `state:"busy"` 时，可以在这里**短暂重试**：
    /// busy 不是结论，不能因为它就报「清空失败」吓用户。
    fn start_index_clear(&mut self) {
        // 已经在清空：不叠加（按钮同时会被置灰，这里是第二道保险）。
        if self.index_clear.is_some() { return; }
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let spawned = std::thread::Builder::new()
            .name("zenfile-index-clear".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || {
                crate::loader::index_clear();
                // 回读一次状态：清空后条目数必须为 0，才算真的生效。
                // 插件报 busy（本帧拿不到锁）时重试，最多约 2 s —— 这里在
                // 工作线程上，阻塞一会儿不影响 UI。
                let mut ok = false;
                let deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    match crate::loader::index_status() {
                        Some(s) if index_is_busy(&s) => {
                            if Instant::now() >= deadline { break; }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        other => {
                            ok = index_clear_verdict(other.as_deref());
                            break;
                        }
                    }
                }
                let _ = tx.send(ok);
            });
        match spawned {
            Ok(_) => {
                self.index_clear = Some((Instant::now(), rx));
                self.index_notice = None;
            }
            Err(_) => self.index_note("无法启动清空线程", false),
        }
    }

    /// 每帧轮询两个后台会话（清空 / 选择器）并把结果**只应用一次**。
    ///
    /// 调用点在 `App::update` 的最前面：即使本帧因为别的原因提前 return，
    /// 状态也不会滞留。全程 `try_recv`/`try_take`，不阻塞。
    /// 收取 zenfile.recovery 后台插件任务结果；任何提前 return 前都要跑。
    fn poll_recovery(&mut self, ctx: &Context) {
        let Some(rx) = self.recovery_rx.as_ref() else { return };
        match rx.try_recv() {
            Ok((op, json)) => {
                self.recovery.scanning = false;
                self.recovery_rx = None;
                let v = serde_json::from_str::<serde_json::Value>(&json).ok();
                if op == 0 {
                    self.recovery.rows.clear();
                    self.recovery.error.clear();
                    if let Some(v) = v {
                        self.recovery.scanned = v.get("scanned").and_then(|x| x.as_u64()).unwrap_or(0);
                        self.recovery.truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
                        self.recovery.error = v.get("error").and_then(|x| x.as_str())
                            .unwrap_or("").to_owned();
                        self.recovery.rows = v.get("rows").and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|x| serde_json::from_value(x.clone()).ok())
                                 .collect()).unwrap_or_default();
                    }
                    if self.recovery.error.is_empty() {
                        self.recovery.notice = format!(
                            "只读扫描完成：{} 条可恢复记录{}",
                            self.recovery.rows.len(),
                            if self.recovery.truncated { "（已到上限，缩小范围可看全）" } else { "" });
                    } else {
                        self.recovery.notice.clear();
                    }
                } else {
                    let ok = v.as_ref().and_then(|x| x.get("ok")).and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    if ok {
                        let path = v.as_ref().and_then(|x| x.get("path"))
                            .and_then(|x| x.as_str()).unwrap_or("");
                        let bytes = v.as_ref().and_then(|x| x.get("bytes"))
                            .and_then(|x| x.as_u64()).unwrap_or(0);
                        self.recovery.notice = format!(
                            "已恢复 {bytes} 字节 → {path}（原位置与卷均未改动）");
                    } else {
                        let e = v.as_ref().and_then(|x| x.get("error"))
                            .and_then(|x| x.as_str()).unwrap_or("插件没有返回结果");
                        self.recovery.notice = format!("恢复失败：{e}");
                    }
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.recovery.scanning = false;
                self.recovery_rx = None;
                self.recovery.notice = "恢复插件线程已退出，请重试".into();
                ctx.request_repaint();
            }
        }
    }

    fn poll_index_ops(&mut self, ctx: &Context) {
        let mut repaint = false;

        // ① 清空索引 -------------------------------------------------------
        let mut clear_done: Option<bool> = None;
        let mut clear_late = false;
        if let Some((at, rx)) = self.index_clear.as_ref() {
            match rx.try_recv() {
                Ok(ok) => clear_done = Some(ok),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if at.elapsed() >= INDEX_CLEAR_UI_TIMEOUT { clear_late = true; }
                    else { repaint = true; }   // 让「正在清空…」的扫光动起来
                }
                // 工作线程没投递就没了：按失败处理，界面必须回到可用状态。
                Err(std::sync::mpsc::TryRecvError::Disconnected) => clear_done = Some(false),
            }
        }
        if clear_late {
            self.index_clear = None;
            self.index_note("清空超时：索引组件没有响应（已放弃等待）", false);
            repaint = true;
        }
        if let Some(ok) = clear_done {
            self.index_clear = None;
            self.refresh_index_status();
            if self.index_mode {
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            self.index_note(
                if ok { "索引已清空（内存索引与磁盘快照都已删除）" }
                else { "清空已完成，但索引仍报告有条目（可用「立即重建」重来）" },
                ok);
            repaint = true;
        }

        // ② 添加索引范围的选择器 -------------------------------------------
        let mut pick_done: Option<(bool, Option<Vec<PathBuf>>)> = None;
        let mut pick_late = false;
        if let Some(pick) = self.index_pick.as_mut() {
            match pick.job.try_take() {
                Some(res) => pick_done = Some((pick.folder, res)),
                None => {
                    if pick.at.elapsed() >= INDEX_PICK_UI_TIMEOUT { pick_late = true; }
                    else { repaint = true; }   // 「等待选择…」的三点跳动
                }
            }
        }
        if pick_late {
            self.index_pick = None;
            self.index_note("选择器没有返回结果（已放弃等待）", false);
            repaint = true;
        }
        if let Some((folder, res)) = pick_done {
            // 先丢弃会话句柄：同一份结果绝不会在下一帧被应用第二次。
            self.index_pick = None;
            match res {
                Some(paths) if !paths.is_empty() => {
                    let mut added = 0usize;
                    let mut first = String::new();
                    for path in &paths {
                        if self.index_push_root(path) {
                            added += 1;
                            if first.is_empty() {
                                first = path.display().to_string();
                            }
                        }
                    }
                    if added == 0 {
                        self.index_note(format!(
                            "已在索引范围内：{}", paths[0].display()), false);
                    } else {
                        self.index_note(format!(
                            "已加入索引范围（{added} 项，正在重建）：{first}"), true);
                    }
                }
                _ => {
                    self.index_note(
                        if folder { "已取消选择文件夹" } else { "已取消选择文件" },
                        false);
                }
            }
            repaint = true;
        }

        if repaint { ctx.request_repaint(); }
    }

    /// 把两个后台会话的状态打包给 UI（只读快照，UI 不持有任何锁）。
    fn index_ops_snapshot(&self) -> crate::ui::IndexOps {
        crate::ui::IndexOps {
            clearing: self.index_clear.is_some(),
            clearing_secs: self.index_clear.as_ref()
                .map(|(at, _)| at.elapsed().as_secs_f32()).unwrap_or(0.0),
            picking: self.index_pick.is_some(),
            picking_secs: self.index_pick.as_ref()
                .map(|p| p.at.elapsed().as_secs_f32()).unwrap_or(0.0),
            picking_folder: self.index_pick.as_ref().map(|p| p.folder).unwrap_or(true),
            notice: self.index_notice.as_ref()
                .map(|(s, at, ok)| (s.clone(), at.elapsed().as_secs_f32(), *ok)),
        }
    }

    // -----------------------------------------------------------------------
    // 另两处「点浏览就冻死主窗口」的旧调用点：打开方式浏览 / 自定义背景
    // -----------------------------------------------------------------------

    /// 发起一次**非阻塞**选择器请求（打开方式浏览 / 自定义背景）。
    ///
    /// 根因与索引页那两个按钮完全同源：旧代码在 `Action` 分支里同步调
    /// `pick_sync`（`while … sleep(40ms)` 轮询结果文件，最长 600 s），于是
    /// `App::update` 不返回、winit 消息循环停摆，主窗口「(未响应)」；而被这个
    /// 僵死前台窗口拉起来的独立选择器进程又拿不到输入焦点，两个窗口一起死。
    /// 现在只 `pick_async` 起工作线程，UI 立刻返回，结果由 `poll_ui_picks` 取。
    fn start_ui_pick(&mut self, slot: PickSlot) {
        // 同一路已经在等：直接忽略这次点击（不叠加、不排队、不重置计时）。
        if !self.picks.accepting(slot) { return; }
        let (exts, title): (&[&str], &str) = match slot {
            PickSlot::OpenWith => (
                &["exe", "com", "bat", "cmd", "lnk"], "选择打开方式"),
            PickSlot::Background => (
                &["png", "jpg", "jpeg", "bmp", "webp", "gif",
                  "mp4", "mkv", "avi", "mov", "wmv", "webm"],
                "选择背景图片或视频"),
        };
        match crate::filepicker::pick_async(None, exts, title, false) {
            Some(job) => {
                self.picks.install(slot, job);
                self.dirty = true;
            }
            None => self.picks.note(slot, "选择器无法启动（找不到 ZenFile.exe）", false),
        }
    }

    /// 每帧轮询两处非阻塞选择器，并把结果**只落地一次**。
    ///
    /// 与 `poll_index_ops` 同构：`try_take()` 绝不阻塞；拿到结果的当帧就把槽位
    /// `take()` 掉（清空），所以同一份结果不可能被应用两次。重绘也只在动效
    /// 期间请求：呼吸点（等待中）与提示的淡入淡出。
    fn poll_ui_picks(&mut self, ctx: &Context) {
        let mut repaint = false;
        let mut animating = false;
        for slot in [PickSlot::OpenWith, PickSlot::Background] {
            let step = match self.picks.slot_mut(slot).as_mut() {
                Some(w) => pick_step(w.job.try_take(), w.at.elapsed()),
                None => continue,
            };
            match step {
                // 还在等：只让「等待选择…」的呼吸点继续动，不阻塞任何东西。
                PickStep::Pending => animating = true,
                PickStep::Timeout => {
                    self.picks.take(slot);
                    self.picks.note(slot, "选择器没有响应（已放弃等待，可重试）", false);
                    repaint = true;
                }
                PickStep::Got(found) => {
                    // 先把槽位清空，再落地结果：即使落地逻辑出错也不会重复应用。
                    self.picks.take(slot);
                    match slot {
                        PickSlot::OpenWith => self.finish_openwith_pick(found),
                        PickSlot::Background => self.finish_background_pick(found),
                    }
                    repaint = true;
                }
            }
        }
        // 提示还在展示期（含 3.2→4.0 s 的淡出）也要继续请帧，静默后彻底安静。
        if self.picks.notice_live(PickSlot::OpenWith) || self.picks.notice_live(PickSlot::Background) {
            animating = true;
        }
        if animating { ctx.request_repaint_after(Duration::from_millis(33)); }
        if repaint { ctx.request_repaint(); }
    }

    /// 「打开方式 → 在这台电脑上选择其它应用…」的结果落地。
    ///
    /// 与原同步逻辑一致：把选中的应用插到候选最前并选中（`add_choice` 自己处理
    /// 同名去重）。对话框如果在等待期间被关掉了，就没有可加的候选，安静丢弃
    /// —— 这是用户自己关的窗，不需要再提示。
    fn finish_openwith_pick(&mut self, found: Option<Vec<PathBuf>>) {
        let Some((exe, name)) = openwith_pick_choice(found) else {
            self.picks.note(PickSlot::OpenWith, "已取消选择", false);
            return;
        };
        let choice = crate::openwith::AppChoice {
            name: name.clone(),
            exe,
            icon: crate::coloricons::ColorIcon::App,
            recommended: false,
        };
        if let Some(d) = self.open_with.as_mut() {
            d.add_choice(choice);
            self.picks.note(PickSlot::OpenWith, format!("已加入候选应用：{name}"), true);
            self.dirty = true;
        }
    }

    /// 「自定义背景 → 选择图片 / 视频…」的结果落地（只接受存在且是文件的路径）。
    fn finish_background_pick(&mut self, found: Option<Vec<PathBuf>>) {
        let (path, text, ok) = background_pick_outcome(found);
        if let Some(p) = path {
            self.background = Some(p);
            self.dirty = true;
        }
        self.picks.note(PickSlot::Background, text, ok);
    }

    /// 两处选择器的只读快照（UI 不持有句柄，也不加锁）。
    fn ui_picks_snapshot(&self) -> crate::ui::PickUi {
        fn notice(n: Option<&(String, Instant, bool)>) -> Option<(String, f32, bool)> {
            n.map(|(s, at, ok)| (s.clone(), at.elapsed().as_secs_f32(), *ok))
        }
        crate::ui::PickUi {
            openwith_picking: !self.picks.accepting(PickSlot::OpenWith),
            openwith_secs: self.picks.waiting_secs(PickSlot::OpenWith).unwrap_or(0.0),
            openwith_notice: notice(self.picks.notice(PickSlot::OpenWith)),
            background_picking: !self.picks.accepting(PickSlot::Background),
            background_secs: self.picks.waiting_secs(PickSlot::Background).unwrap_or(0.0),
            background_notice: notice(self.picks.notice(PickSlot::Background)),
        }
    }

    /// 写入 `roots` 并立刻重建：范围变了还等周期门到点才扫，用户会以为设置没生效。
    fn index_write_roots(&mut self, roots: &str) {
        if self.plugin_str("zenfile.index", "roots", "") == roots { return; }
        crate::loader::index_set("roots", roots);
        PluginHost::set_setting(
            &mut self.plugin_registry, "zenfile.index", "roots", roots);
        let _ = crate::loader::index_rebuild();
        self.index_build_at = Instant::now();
        self.refresh_index_status();
    }

    /// 每帧节流状态刷新 + 按间隔自动重建。
    ///
    /// 自动重建要同时过**三道门**（见 `index_auto_due`）：周期门（`auto_rebuild`
    /// + `rebuild_interval_min`）、空闲门（`auto_idle` + `idle_minutes`）、时间段
    /// 门（`auto_schedule` + `schedule_start..schedule_end`）。三者的关系是
    /// **与**：全部满足才触发，任一条不满足就整轮跳过（不累计「欠下的重建」，
    /// 否则从休眠/全屏会议回来会立刻连扫好几次）。此外还要求：插件与 DLL 都在、
    /// DLL 报的 `enabled` 与 `auto_rebuild` 都开着、当前没有扫描在跑。
    ///
    /// 空闲门的起点是 `max(index_last_input, index_gate_at)`：**本窗口**最后一次
    /// 键鼠输入，或门控参数最后一次被改动，取较晚的一个（见 `index_idle_origin`）。
    /// 门控参数一改就把起点抬到当前时刻，所以「刚打开开关就立刻全盘重建」不可能
    /// 发生；一直有输入时也不会误判为空闲。
    ///
    /// 设置页的「立即重建」按钮走 `Action::RebuildIndex`，**不经过这里**，因此
    /// 手动重建永远不受任何门控限制。
    fn tick_index(&mut self, ctx: &Context) {
        // 插件在设置页关掉之后必须彻底停摆：不再轮询状态、不再按间隔重建
        // 索引，否则「关闭索引」对内存/CPU 没有任何效果。
        if !self.index_plugin_enabled() { return; }
        if !crate::loader::index_available() { return; }
        // 空闲门的数据源：只有真正发生了本窗口键鼠事件才推进计时。
        if frame_has_user_input(ctx.input(|i| InputProbe {
            events: i.events.len(),
            pointer_delta: i.pointer.delta(),
            pointer_down: i.pointer.any_down(),
        })) {
            self.index_last_input = Instant::now();
        }
        // 门控参数刚被改过（含本轮第一次看到这个签名）：空闲起点直接抬到此刻。
        // 参数一变，空闲计时从 0 重新开始，所以「刚打开开关 / 刚把 idle_minutes
        // 改小」之后的第一次 tick 一定不会通过空闲门。
        let sig = self.index_gate_signature();
        if sig.changed_from(self.index_gate_sig) {
            self.index_gate_sig = Some(sig);
            self.index_gate_at = Instant::now();
        }
        if self.index_status_at.elapsed() >= Duration::from_millis(500) {
            self.refresh_index_status();
        }
        let (running, interval, enabled, auto) =
            serde_json::from_str::<serde_json::Value>(&self.index_status)
                .map(|v| (
                    v["running"].as_bool().unwrap_or(false),
                    v["interval_min"].as_u64().unwrap_or(0),
                    v["enabled"].as_bool().unwrap_or(false),
                    v["auto_rebuild"].as_bool().unwrap_or(false),
                )).unwrap_or((false, 0, false, false));
        // 三道门各自求值再汇总：分开写是为了让「为什么这轮没扫」一眼可读。
        let interval_due = interval_gate_open(interval, self.index_build_at.elapsed());
        // 空闲起点 = max(最后一次本窗口键鼠输入, 门控参数最后一次被改动)。
        let idle_ok = idle_gate_open(
            sig.auto_idle,
            index_idle_origin(self.index_last_input, self.index_gate_at).elapsed(),
            sig.idle_minutes,
            self.ops.is_busy(),
        );
        let window_ok =
            schedule_window_open(sig.auto_schedule, sig.start, sig.end, local_minute_of_day());
        if index_auto_due(enabled && auto, running, interval_due, idle_ok, window_ok) {
            let _ = crate::loader::index_rebuild();
            self.index_build_at = Instant::now();
            self.refresh_index_status();
        }
        if running { ctx.request_repaint_after(Duration::from_millis(120)); }
    }

    /// 当前门控参数签名（空闲门 + 时间段门的全部输入，一次读全）。
    fn index_gate_signature(&self) -> IndexGateSig {
        IndexGateSig {
            auto_idle: self.plugin_str("zenfile.index", "auto_idle", "1") != "0",
            idle_minutes: self.plugin_str("zenfile.index", "idle_minutes", "5")
                .parse().unwrap_or(5),
            auto_schedule: self.plugin_str("zenfile.index", "auto_schedule", "0") != "0",
            start: parse_hhmm(&self.plugin_str("zenfile.index", "schedule_start", "02:00")),
            end: parse_hhmm(&self.plugin_str("zenfile.index", "schedule_end", "06:00")),
        }
    }

    /// 把空闲门的起点重置到当前时刻。
    ///
    /// 调用点：索引从「禁用」变「启用」（`sync_index_plugin` / 设置写入分支）、
    /// 门控参数被改动、插件重新加载之后。少了这一步，一个很旧的时间戳（甚至
    /// 构造时的时间戳）会让空闲门在下一帧就通过 → 立刻自动全盘重建。
    fn reset_index_idle(&mut self) {
        self.index_gate_at = Instant::now();
        // `None` 让下一帧的比较必然视为「参数变了」：先关再开这类参数值恰好
        // 没变的操作也要重新计时。
        self.index_gate_sig = None;
    }

    /// 把索引命中转成 Entry，复用已有的 recursive-results 通道与列表渲染。
    fn spawn_index_query(&mut self, leaf: u64) {
        let Some((tab_id, needle)) = self.tree.pane(leaf).map(|p| {
            let t = p.tab();
            (t.id, t.view.filter.clone())
        }) else { return };
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        let tx = self.search_tx.clone();
        if needle.trim().is_empty() {
            let _ = tx.send((gen, tab_id, Vec::new()));
            return;
        }
        let _ = std::thread::Builder::new()
            .name("zenfile-index-query".to_owned())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut results: Vec<Entry> = Vec::new();
                if let Some(json) = crate::loader::index_query(&needle, 0) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) {
                        if let Some(arr) = v.as_array() {
                            for it in arr {
                                let path = it["p"].as_str().unwrap_or("");
                                if path.is_empty() { continue; }
                                let pb = PathBuf::from(path);
                                let is_dir = it["d"].as_i64().unwrap_or(0) != 0;
                                let raw = it["n"].as_str().unwrap_or("");
                                // 开启「也匹配完整路径」时，命中可能只在目录名里。
                                // 列表还会按查询词做一次过滤，因此把路径带进显示名，
                                // 既保证结果可见，也让不同目录的同名文件可区分。
                                let name = if raw.to_lowercase().contains(&needle.to_lowercase()) {
                                    raw.to_owned()
                                } else {
                                    format!("{raw} · {path}")
                                };
                                results.push(Entry {
                                    name,
                                    kind: classify(pb.as_path(), is_dir),
                                    path: pb,
                                    is_dir,
                                    size: it["s"].as_u64().unwrap_or(0),
                                    modified: it["m"].as_i64().unwrap_or(0),
                                    attributes: 0,
                                });
                            }
                        }
                    }
                }
                let _ = tx.send((gen, tab_id, results));
            });
    }

    /// Kick off (or clear) the bounded recursive search for one tab.
    fn spawn_recursive(&mut self, leaf: u64) {
        // 全盘模式：改走内存索引，不再对当前目录做递归枚举。
        if self.index_mode {
            self.spawn_index_query(leaf);
            return;
        }
        let Some((tab_id, path, needle, opt)) = self.tree.pane(leaf).map(|p| {
            let t = p.tab();
            (t.id, t.path.clone(), t.view.filter.clone(), t.view.search)
        }) else { return; };
        if !opt.recursive || needle.trim().is_empty() || is_virtual(&path) {
            if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                t.view.set_recursive_results(Vec::new());
            }
            self.reindex_dirty();
            return;
        }
        self.search_gen = self.search_gen.wrapping_add(1);
        let gen = self.search_gen;
        let tx = self.search_tx.clone();
        let _ = std::thread::Builder::new()
            .name("zenfile-recursive-search".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let results = recursive_search(&path, &needle, opt);
                let _ = tx.send((gen, tab_id, results));
            });
    }

    /// One place that guarantees an icon change is visible on the NEXT frame:
    /// drop thumbnails (including every ancestor fan preview), rasterised
    /// Fluent glyphs and preview-pane textures, then re-enumerate every tab.
    fn clear_icon_caches(&mut self, path: &std::path::Path) {
        self.thumbs.invalidate(path);
        self.thumbs.clear();
        self.icons.clear();
        self.previews.clear();
        self.refresh_all();
    }

    fn fail_rename(&mut self, ctx: &Context, path: &std::path::Path, name: &str,
                   new_name: &str, error: String) {
        self.rename_error = Some(RenameFailure {
            path: path.to_path_buf(),
            name: name.to_owned(),
            new_name: new_name.to_owned(),
            error,
            holders: crate::filelock::describe(path),
            pos: child_viewport_pos(ctx, crate::theme::RENAME_FAIL_W,
                                    crate::theme::RENAME_FAIL_H, 0.0, 0.0),
        });
    }

    fn reload_plugins(&mut self) {
        let saved = self.plugin_registry.saved_settings();
        let mut reg = PluginRegistry::default();
        reg.load_manifests(
            parse_manifests(crate::loader::plugin_manifests_json()
                .as_deref().unwrap_or("[]")),
            parse_contributions(crate::loader::plugin_contributions_json()
                .as_deref().unwrap_or("[]")));
        reg.apply_saved_settings(&saved);
        for id in &self.plugin_uninstalled { reg.uninstall(id); }
        for id in &self.plugin_disabled { reg.set_enabled(id, false); }
        self.plugin_registry = reg;
        self.sync_index_plugin();
        self.sync_recovery_plugin();
    }

    /// 阅读器插件当前是否可用（已安装、已启用、DLL 能力存在）。
    fn reader_active(&self) -> bool {
        self.plugin_registry.is_enabled("zenfile.reader")
    }

    fn plugin_str(&self, plugin: &str, key: &str, fallback: &str) -> String {
        self.plugin_registry.setting(plugin, key)
            .filter(|s| !s.is_empty()).unwrap_or_else(|| fallback.to_owned())
    }

    /// 右键菜单 / 补全可能在非编辑态触发，先自动进入编辑态再插入。
    fn ensure_reader_edit(&mut self) {
        if self.reader_edit.is_none() {
            if let Some(doc) = self.reader_doc.clone() {
                self.reader_edit = Some(ReaderEdit::new(&doc));
            }
        }
    }

    /// 编辑缓冲落盘。force = 立即写；否则等 400ms 防抖窗口。
    fn flush_reader_edit(&mut self, ctx: &Context, force: bool) {
        let Some(edit) = self.reader_edit.as_ref() else { return; };
        if !edit.dirty { return; }
        let auto = self.plugin_str("zenfile.reader", "auto_save", "1") != "0";
        if !force && (!auto || edit.changed.elapsed() < Duration::from_millis(400)) {
            ctx.request_repaint_after(Duration::from_millis(80));
            return;
        }
        let (path, text, enc) = (edit.path.clone(), edit.text.clone(), edit.enc.clone());
        let e = self.reader_edit.as_mut().unwrap();
        match crate::loader::reader_save(&path, &text, &enc) {
            Ok(used) => {
                e.dirty = false;
                e.enc = used.clone();
                e.state = SaveState::Saved;
                e.saved_at = Some(Instant::now());
                e.error.clear();
                if let Some(doc) = self.reader_doc.as_mut() {
                    if doc.path == path {
                        doc.text = text.clone();
                        doc.enc = used;
                        if doc.kind == "markdown" {
                            doc.blocks = crate::loader::reader_blocks(&text);
                        }
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Err(err) => {
                e.dirty = false;
                e.state = SaveState::Failed;
                e.error = err;
                ctx.request_repaint();
            }
        }
    }

    /// 按当前编码 / 视图重新解码文档并预算 Markdown 块。
    fn load_reader_doc(&mut self, src: &Path) {
        if crate::cloud::path::cloud_namespace_candidate(src) {
            self.ops.push_msg(crate::cloud::path::CLOUD_LOCAL_OPERATION_MESSAGE.into(), true);
            self.reader_doc = None;
            self.dirty = true;
            return;
        }
        // 同一个文件还有未保存的编辑时不要用磁盘内容覆盖缓冲区。
        if let Some(e) = self.reader_edit.as_ref() {
            if e.path == src && e.dirty { return; }
        }
        self.reader_edit = None;
        self.reader_inline = None;
        self.reader_export_status = None;
        self.reader_images.clear();
        let want = if self.reader_enc.is_empty() {
            self.plugin_str("zenfile.reader", "default_encoding", "auto")
        } else { self.reader_enc.clone() };
        let Some((text, used)) = crate::loader::reader_decode(src, &want) else {
            self.reader_doc = None;
            return;
        };
        let kind = crate::loader::reader_kind(src);
        let default_view = self.plugin_str("zenfile.reader", "default_view", "render");
        let view = if self.reader_view == 255 {
            if default_view == "source" || default_view == "edit" { 1 } else { 0 }
        } else { self.reader_view.min(1) };
        let blocks = if kind == "markdown" && view == 0 {
            crate::loader::reader_blocks(&text)
        } else { Vec::new() };
        let doc = ReaderDoc {
            path: src.to_path_buf(), enc: used, text, kind, blocks };
        // 源码视图本身就是可编辑预览：重新解码后立刻重建编辑缓冲，
        // 否则切换标签 / 改编码后视图会变成只读空白。
        if self.reader_view == 1 {
            self.reader_edit = Some(ReaderEdit::new(&doc));
        }
        self.reader_doc = Some(doc);
    }

    fn refresh_all(&mut self) {
        let mut jobs = Vec::new();
        collect_tab_ids(&self.tree, &mut jobs);
        for (leaf, idx) in jobs { self.start_load(leaf, idx); }
        self.dirty = true;
    }

    fn reindex_dirty(&mut self) {
        for_each_view(&mut self.tree, &mut |v: &mut DirView| { if v.dirty { v.reindex(); } });
    }

    fn watch(&mut self) {
        // 目录时间戳只能在后台线程取：`std::fs::metadata` 打到掉线的网络盘
        // 时单次可阻塞数十秒，而旧实现每 1.2 秒在绘制线程对每个标签页各做
        // 一次 —— 这就是「窗口莫名未响应」的另一条路径。
        let mut got = Vec::new();
        while let Ok(item) = self.watch_rx.try_recv() { got.push(item); }
        let now = Instant::now();
        for (tab_id, generation, stamp, complete, baseline) in got {
            if self.watch_inflight.get(&tab_id) == Some(&generation) {
                self.watch_inflight.remove(&tab_id);
            }
            let Some(stamp) = stamp else { continue; };
            let current_generation = find_tab(&self.tree, tab_id)
                .and_then(|(leaf, idx)| self.tree.pane(leaf).and_then(|pane| pane.tabs.get(idx)))
                .map(|tab| tab.view.generation);
            let Some(current_generation) = current_generation else { continue; };
            if !watch_result_is_current(current_generation, generation) { continue; }
            apply_watch_result(
                tab_id,
                stamp,
                complete,
                baseline,
                &mut self.watch_stamps,
                &mut self.watch_pending,
                now,
            );
        }
        if self.last_watch.elapsed() >= Duration::from_millis(1200) {
            self.last_watch = now;
            let mut jobs = Vec::new();
            collect_paths(&self.tree, &mut jobs);
            let live: std::collections::HashSet<u64> =
                jobs.iter().map(|(id, ..)| *id).collect();
            self.watch_stamps.retain(|id, _| live.contains(id));
            self.watch_pending.retain(|id, _| live.contains(id));
            for (tab_id, path, generation, complete) in jobs {
                if !filesystem_watch_allowed(&path) { continue; }
                if self.watch_inflight.contains_key(&tab_id) { continue; }
                self.watch_inflight.insert(tab_id, generation);
                if self.watch_tx.send((tab_id, path, generation, complete, false)).is_err() {
                    self.watch_inflight.remove(&tab_id);
                    break;
                }
            }
        }
        let due: Vec<u64> = self.watch_pending.iter()
            .filter(|(_, t)| t.elapsed() >= Duration::from_millis(320))
            .map(|(k, _)| *k)
            .collect();
        for id in due {
            self.watch_pending.remove(&id);
            if let Some((leaf, idx)) = find_tab(&self.tree, id) {
                self.start_load(leaf, idx);
            }
        }
    }

    /// Drop transient caches and return the working set when the shell is hidden.
    /// Hide the shell and drop its transient child viewports. An immediate
    /// viewport is a separate top-level window, so hiding only the root would
    /// leave an orphan Properties / transfer window on the desktop.
    fn hide_window(&mut self, _ctx: &Context) {
        self.properties.clear();
        self.properties_active = PathBuf::new();
        self.compact_path = PathBuf::new();
        self.compact_finished = false;
        self.compact_stop.store(true, Ordering::SeqCst);
        self.operations_open = false;
        // Closing the window is a session boundary for transient UI: the
        // staging flyout must be collapsed again when the tray restores it.
        self.stage_panel_open = false;
        self.press.stage_edit = false;
        // 关闭＝隐藏窗口、进程留在后台：不建托盘图标，窗口用 SW_HIDE
        // 真正藏起来，不再保留任何可见或半透明窗口资源，也不占任务栏。
        tray::hide_shell_hwnd(self.hwnd);
        self.suspended = true;
        self.suspend_cleanup();
    }

    /// Real exit: 只有显式「退出」动作（菜单 / ForceQuit / --bench）才走到这里。
    ///
    /// The visible windows go away inside this frame — the close button must
    /// not sit on a fully painted window while the final save runs — and the
    /// `Close` command is only a courtesy. `SW_HIDE` on the root stops winit
    /// from dispatching, so the run loop may never reach `on_exit`; the exit
    /// snapshot is therefore queued on the writer thread here and a one-shot
    /// watchdog guarantees the process leaves Task Manager either way.
    fn begin_exit(&mut self, ctx: &Context) {
        self.force_quit = true;
        tray::hide_shell_popups(self.hwnd);
        tray::hide_shell_hwnd(self.hwnd);
        // 界面先走：窗口消失的同一帧把热窗子进程清掉，剩下的只有状态落盘。
        crate::hotwindow::stop_hot();
        self.queue_final_save();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
        arm_exit_watchdog();
    }

    /// Queue the exit snapshot without waiting for it: the window is already
    /// gone, so nothing observable depends on the write landing this frame.
    fn queue_final_save(&mut self) {
        if !should_persist_state(self.persist_paths, self.hot_mode) {
            return;
        }
        self.state_saves.cancel_pending();
        let Some(snapshot) = self.persisted_snapshot() else { return };
        let merge_baseline = if self.merge_with_disk {
            self.startup_baseline.clone()
        } else {
            None
        };
        self.state_generation = self.state_generation.wrapping_add(1);
        let generation = self.state_generation;
        match self
            .state_writer
            .enqueue_with_options(snapshot, generation, merge_baseline, true)
        {
            Ok(ticket) => self.exit_ticket = Some(ticket),
            Err(error) => eprintln!("[ZenFile] failed to queue the exit state save: {error}"),
        }
    }

    fn suspend_cleanup(&mut self) {
        self.previews = PreviewCache::default();
        self.icons = ColorIconCache::default();
        self.thumbs = ThumbCache::default();
        self.menu = None;
        self.submenu = None;
        self.submenu_pinned = false;
        self.search_panel = false;
        let _ = crate::loader::trim_working_set();
    }

    /// Records press origins only. Every action fires on the corresponding
    /// RELEASE (see `ui::released` / `key_released` / `button_released`).
    fn sync_press(&mut self, ctx: &Context) {
        // Set by the title strip on the frame a tab drag finishes, so that the
        // releasing click cannot also activate/close a tab or a list row.
        self.press.tab_drag_consumed = false;
        // 右键拖到边缘分屏：提交那一帧吞掉同一次右键松开，下一帧再放开。
        self.press.split_drag_consumed = false;
        let (pp, sp, pr, sr, pos, origin, time, pdown) = ctx.input(|i| {
            let p = &i.pointer;
            (
                p.primary_pressed(), p.secondary_pressed(),
                p.primary_released(), p.secondary_released(),
                p.latest_pos(), p.press_origin(), i.time, p.primary_down(),
            )
        });
        // A sash gesture or a layout-editor brick drag is kept alive through
        // the release frame (where it commits), and retired on the next idle
        // frame. This also prevents a stale drag if the user leaves the page.
        if !pdown && !pr {
            self.press.layout_drag = None;
            self.press.layout_editor = None;
            self.press.column_drag = None;
        }
        // A selected preview chip belongs to the settings tab only; leaving
        // the page must not leave a stale outline when the user comes back.
        let in_settings = self.active_tab().map(|t| is_settings(&t.path)).unwrap_or(false);
        if !in_settings { self.press.layout_selected = None; }
        if self.press.clear_primary {
            self.press.primary_origin = None;
            self.press.clear_primary = false;
        }
        if self.press.clear_secondary {
            self.press.secondary_origin = None;
            self.press.clear_secondary = false;
        }
        if pp {
            // 快速点击可能在同一帧同时按下并松开；此时 egui 已清掉
            // press_origin，但 latest_pos 仍是这次点击的位置。
            self.press.primary_origin = origin.or(pos);
            self.press.press_at = pos.map(|p| (p, time));
            // A NEW gesture always starts clean. Without this, a latch left
            // by a cancelled OLE drag could survive into the next drag and
            // swallow its release (the drop would silently do nothing).
            self.press.swallow_release = false;
            // Only a genuine new press unlocks gestures. Clearing this on an
            // idle frame would let the stale "button held" state right after
            // DoDragDrop seed a rubber band under the staging flyout.
            self.press.gesture_locked = false;
        }
        // A right-button drag is a first-class gesture (Explorer uses it to
        // offer Copy/Move). Seed the same press origin/time for it.
        if sp {
            self.press.secondary_origin = origin;
            self.press.press_at = pos.map(|p| (p, time));
            // 右键按下的物理光标：分屏拖拽用它 + 物理位移推算窗口内光标，
            // 保证与 egui 的 rect 同坐标系（外框换算会偏一圈，窗口移动更偏）。
            self.press.split_phys_origin = Some(crate::native_drag::screen_cursor());
        }
        if pp {
            self.press.primary_mods = ctx.input(|i| i.events.iter().find_map(|event| match *event {
                egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: true, modifiers, .. } => Some(modifiers),
                _ => None,
            }));
        }
        if pr {
            self.press.clear_primary = true;
            self.press.prev_primary = self.press.last_primary;
            self.press.last_primary = pos.map(|p| (p, time));
            self.press.prev_primary_mods = self.press.primary_mods;
            // 连点手势：同一点上连续的松开只允许改变一次布局，后续松开退回
            // 单击（见 ui::PressState::note_chain_release）。三击的第三下因此
            // 不会再被当成新控件上的双击。
            self.press.note_chain_release(pos, time);
        } else {
            self.press.chain_hot = false;
            self.press.drop_expired_chain(time);
        }
        if sr { self.press.clear_secondary = true; }
        // 右键拖拽分屏的兜底：物理右键早就松了、却连松开事件都没收到
        // （焦点被抢 / 系统吞了事件），会话必须收掉，否则下一次普通右键
        // 会被它挡住、菜单弹不出来。
        if self.press.split_drag.is_some() && !sr && !crate::native_drag::secondary_down() {
            self.press.split_drag = None;
            crate::native_drag::release_capture();
        }
    }

    fn collect_keys(&self, ctx: &Context) -> Vec<Action> {
        let leaf = self.active_leaf;
        // Mouse side buttons (X1/X2) map to Explorer-style back / forward.
        // winit reports them as Back/Forward, egui-winit maps those to Extra1/Extra2.
        let side: Vec<Action> = ctx.input(|i| {
            let mut s = Vec::new();
            if i.pointer.button_released(egui::PointerButton::Extra1) {
                s.push(Action::Back { leaf });
            }
            if i.pointer.button_released(egui::PointerButton::Extra2) {
                s.push(Action::Forward { leaf });
            }
            s
        });

        // Recording a new chord owns the whole keyboard: no shell shortcut,
        // including Esc-to-close-menu, may fire while the settings page waits.
        if let Some(index) = self.shortcut_capture {
            return ctx.input(move |i| {
                let mut v = side;
                if i.key_released(egui::Key::Escape) {
                    v.push(Action::CaptureShortcut(None));
                    return v;
                }
                for e in &i.events {
                    if let egui::Event::Key { key, pressed: false, repeat: false, modifiers, .. } = e {
                        // A bare Backspace clears the binding instead of assigning it.
                        let chord = if *key == egui::Key::Backspace
                            && !modifiers.ctrl && !modifiers.shift && !modifiers.alt
                        {
                            String::new()
                        } else {
                            Binding::new(*key, modifiers.ctrl, modifiers.shift, modifiers.alt).chord()
                        };
                        v.push(Action::AssignShortcut { index, chord });
                        break;
                    }
                }
                v
            });
        }

        // egui keeps `Memory::focused()` on a TextEdit even after the pointer
        // clicks elsewhere. Suppressing the whole keyboard there would kill
        // every shell shortcut for the rest of the session, so only the chords
        // that genuinely type into the field are held back. Escape gives the
        // field an explicit way to release focus.
        let editing = ctx.memory(|m| m.focused());
        if ctx.input(|i| i.key_released(egui::Key::Escape)) {
            if let Some(id) = editing { ctx.memory_mut(|m| m.surrender_focus(id)); }
        }
        // 阅读器编辑器同样是模态文本输入：Ctrl+A/C/X/V 等和文件列表冲突的
        // 和弦必须让给 TextEdit，否则打字时会顺带选中/剪切磁盘文件。
        let in_text = editing.is_some() || self.reader_edit.is_some();
        // An inline rename is a MODAL text edit. `Memory::focused()` is not a
        // reliable guard: the virtualised row (and therefore its TextEdit) may
        // be scrolled out of view, and focus is only requested during draw -
        // AFTER this function has already dispatched keys. Without this gate,
        // Enter fires `Cmd::OpenSelected` and walks INTO the folder instead of
        // committing the new name. egui's TextEdit still handles Ctrl+A/C/X/V.
        let renaming = self.rename.is_some();
        // 菜单编辑器开着时，Esc 归编辑器：先退出改名，再退出编辑态。菜单本身
        // 不能因为按了一下 Esc 就整个消失（用户会以为改动丢了）。
        let editing_menu = self.new_menu_editor.is_some();
        let zoom = self.cfg.zoom;
        let index = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
        ctx.input(move |i| {
            let mut v = side;
            if !editing_menu && i.key_released(egui::Key::Escape) {
                v.push(Action::CloseMenu);
            }
            // One table drives both dispatch and the settings page. Each chord
            // is unique, so at most one command fires per released key.
            if !renaming {
                for cmd in Cmd::ALL {
                    let mut matched = false;
                    for binding in [self.shortcuts.get(*cmd), Shortcuts::additional(*cmd)]
                        .into_iter().flatten() {
                        if in_text && binding.text_edit_conflict() { continue; }
                        if binding.released_in(&i.events) { matched = true; break; }
                    }
                    if matched { v.push(cmd_action(*cmd, leaf, index)); }
                }
            }
            if i.modifiers.ctrl && i.smooth_scroll_delta.y.abs() > 0.5 {
                v.push(Action::SetZoom(zoom + i.smooth_scroll_delta.y * 0.0015));
            }
            v
        })
    }

    fn apply_actions(&mut self, ctx: &Context, actions: Vec<Action>) {
        for a in actions { self.apply_one(ctx, a); }
    }

    /// When the global WOF compression job finishes, re-stat the folder it
    /// acted on so 磁盘占用 / 占用空间 reflect the new (compressed) on-disk
    /// size. Driven off a rising edge so it fires exactly once per job, even
    /// in auto-compress mode where `finished` then stays latched.
    fn poll_compact_finish(&mut self) {
        let finished = self.compact_progress.lock().map(|g| g.finished).unwrap_or(false);
        if finished && !self.compact_finished {
            self.compact_finished = true;
            let path = self.compact_path.clone();
            if !path.as_os_str().is_empty() {
                if let Some(st) = self.properties.get_mut(&path) {
                    st.status = Some(("压缩任务已完成，正在刷新占用空间".to_owned(), false));
                    let result = st.result.clone();
                    spawn_stat(path.clone(), result);
                }
            }
        }
        if !finished { self.compact_finished = false; }
    }

    /// 把一次已完成的扫描写入有限大小的缓存。缓存让「关掉再打开」不再
    /// 触发整盘遍历；显式重新扫描会先作废旧条目。
    fn poll_space_cache(&mut self) {
        let fresh: Vec<(PathBuf, Arc<crate::space::SpaceNode>, crate::space::ScanProgress)> =
            self.space_windows.iter()
                .filter(|(_, st)| !st.cached)
                .filter_map(|(k, st)| {
                    let (r, p) = st.scan.snapshot();
                    match r { Some(Ok(n)) => Some((k.clone(), n, p)), _ => None }
                }).collect();
        for (k, root, progress) in fresh {
            self.space_cache.insert(k.clone(), SpaceCacheEntry {
                root, progress, at: Instant::now(),
            });
            if let Some(st) = self.space_windows.get_mut(&k) { st.cached = true; }
        }
        self.space_cache.retain(|_, e| e.at.elapsed() < SPACE_CACHE_TTL);
        while self.space_cache.len() > 4 {
            let oldest = self.space_cache.iter().min_by_key(|(_, e)| e.at)
                .map(|(k, _)| k.clone());
            match oldest { Some(k) => { self.space_cache.remove(&k); }, None => break }
        }
    }

    /// 下钻 / 回到根：记录历史，使鼠标侧键与 Alt+←→ 能原路返回。
    fn space_set_focus(&mut self, path: &Path, focus: PathBuf, remember: bool) {
        let Some(st) = self.space_windows.get_mut(path) else { return; };
        if st.focus == focus { return; }
        st.focus = focus.clone();
        if remember {
            st.focus_history.truncate(st.focus_pos + 1);
            st.focus_history.push(focus);
            if st.focus_history.len() > 64 {
                let drop = st.focus_history.len() - 64;
                st.focus_history.drain(0..drop);
                st.focus_pos = st.focus_pos.saturating_sub(drop);
            }
            st.focus_pos = st.focus_history.len() - 1;
        }
        self.space_gen = self.space_gen.wrapping_add(1);
        st.gen = self.space_gen;
    }

    /// 沿下钻历史前进一步或后退一步。
    fn space_step_focus(&mut self, path: &Path, delta: isize) {
        let Some(st) = self.space_windows.get_mut(path) else { return; };
        let np = if delta < 0 { st.focus_pos.saturating_sub(1) }
            else { (st.focus_pos + 1).min(st.focus_history.len().saturating_sub(1)) };
        if np == st.focus_pos { return; }
        st.focus_pos = np;
        st.focus = st.focus_history[np].clone();
        self.space_gen = self.space_gen.wrapping_add(1);
        st.gen = self.space_gen;
    }

    /// Load `path` into one tab. `remember` is true for a fresh navigation
    /// (pushes a history entry) and false for Back / Forward (the cursor has
    /// already been moved by the caller).
    ///
    /// Virtual pages (MTP devices, archives, readers) are NOT Win32 paths:
    /// they must be dispatched to their own loaders. Sending one to
    /// `Enumerator::start` makes the worker call std::fs::read_dir on a
    /// `::{ZENFILE-…}` string, which renders as the red "无法读取目录" error.
    fn load_path(&mut self, ctx: &Context, leaf: u64, path: PathBuf, remember: bool) {
        hot_trace("load_path_enter", || format!("leaf={leaf} remember={remember} path={}", path.display()));
        self.load_path_inner(ctx, leaf, path, remember);
        hot_trace("load_path_exit", || "completed".into());
    }

    fn load_path_inner(&mut self, ctx: &Context, leaf: u64, path: PathBuf, remember: bool) {
        if crate::cloud::path::malformed_cloud_namespace(&path) {
            self.reject_cloud_local_operation(ctx, &[path]);
            return;
        }
        if remember {
            if let Some(tab) = self.tree.pane(leaf).map(|pane| pane.tab()) {
                self.dir_scrolls.insert((tab.id, tab.view.path.clone()), tab.view.scroll_offset);
            }
        }
        // 进入驱动器根：状态栏要显示硬盘信息，这里就触发一次后台采集。
        // `request` 自带缓存与 in-flight 去重，重复进入同一盘不会重复测速。
        if zenfile_core::model::is_drive_root(&path) {
            crate::diskinfo::request(&path);
        }
        if is_cloud_listing_path(&path) {
            let Some(pane) = self.tree.pane_mut(leaf) else { return; };
            let idx = pane.active;
            pane.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.start_cloud_load(leaf, idx);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        // 压缩包内部路径：不启动文件系统枚举，直接由插件填视图。
        if let Some((src, inner)) = archive_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_archive_view(leaf, &src, &inner);
            self.finish_load(ctx, &path);
            return;
        }
        // 阅读器页：同样不进文件系统枚举器，由插件解码填充。
        if let Some(src) = reader_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_reader_doc(&src);
            self.finish_load(ctx, &path);
            return;
        }
        // 便携设备虚拟页：内容来自 Shell 命名空间，后台线程枚举。
        if let Some((name, id, inner)) = device_source(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_device_view(leaf, &path, &name, &id, &inner);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        // 回收站虚拟页：内容来自系统回收站快照，绝不能交给 Win32 枚举器。
        if is_recycle(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            self.load_recycle_view(leaf);
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        if is_tasks(&path) {
            let Some(p) = self.tree.pane_mut(leaf) else { return; };
            p.tab_mut().navigate(path.clone(), u64::MAX, remember);
            crate::procman::refresh(true);
            crate::sysmon::refresh(true);
            crate::sysservices::refresh(true);
            crate::sysconnections::refresh(true);
            crate::taskhistory::sample();
            self.finish_load(ctx, &path);
            ctx.request_repaint_after(Duration::from_millis(120));
            return;
        }
        let Some((tab_id, hidden, system)) = self.tree.pane(leaf)
            .map(|p| { let t = p.tab(); (t.id, t.show_hidden, t.show_system) }) else { return; };
        let gen = self.enums.start(tab_id, path.clone(), hidden, system);
        let cur_mode = self.tree.pane(leaf).map(|p| p.tab().view_mode);
        let remembered = self.dir_modes.get(&path).copied()
            .or(cur_mode).unwrap_or(self.default_view_mode);
        if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
            t.navigate(path.clone(), gen, remember);
            t.view_mode = remembered;
        }
        self.rebaseline_watch(tab_id);
        self.finish_load(ctx, &path);
    }

    /// 进入回收站页时立刻触发一次后台刷新，并先把已有快照填进视图。
    fn load_recycle_view(&mut self, leaf: u64) {
        crate::recycle::refresh(true);
        self.apply_recycle_snapshot(leaf);
    }

    /// 把回收站快照写成 DirView 条目；重建时保留仍然有效的选择态，否则
    /// 每 400 ms 的轮询会把用户刚选中的项目清掉，导致「还原」永远为空。
    fn apply_recycle_snapshot(&mut self, leaf: u64) {
        let entries = crate::recycle::entries();
        let err = crate::recycle::error();
        let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) else { return; };
        let selected = t.view.selection.clone();
        t.view.begin_load(u64::MAX);
        t.view.path = recycle_path();
        t.view.push_batch(entries);
        t.view.reindex();
        t.view.complete = true;
        t.view.error = err;
        t.view.dirty = true;
        t.view.selection = selected.into_iter()
            .filter(|p| t.view.entries.iter().any(|e| e.path == *p))
            .collect();
    }

    /// 执行一条 AI 提议的文件操作。
    ///
    /// 全部走 ZenFile 自己的落盘路径：新建复用 `new_item` 的目录创建分支，
    /// 重命名复用 `loader::core_rename`（与界面里 F2 重命名同一实现），
    /// 删除走 `OpQueue` 的回收站任务（可还原），导航走 `load_dir`。
    /// 任何情况下都不启动命令行或外部进程。
    fn run_ai_op(&mut self, ctx: &Context, op: zenfile_core::model::AiFileOp) {
        use zenfile_core::model::AiFileOp;
        let leaf = self.active_leaf;
        let dir = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
        if is_virtual(&dir) || dir.as_os_str().is_empty() {
            self.ops.push_msg("当前位置不支持文件操作".into(), true);
            self.dirty = true;
            return;
        }
        match op {
            AiFileOp::NewFolder { dir: _, name } => {
                let target = crate::ai::resolve_target(&dir, std::path::Path::new(&name));
                let Some(target) = target else {
                    self.ops.push_msg("已忽略：目标不在当前目录内".into(), true);
                    self.dirty = true;
                    return;
                };
                if target.exists() {
                    self.ops.push_msg(format!("已存在同名项：{name}"), true);
                } else {
                    // NewFolder 只读 dest：sources 仅用于进度卡片的来源显示。
                    // 传成 sources 会「成功完成 0 个文件」却什么都没建。
                    self.ops.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
                    // 任务在后台线程里落盘，完成后由 need_refresh 重新枚举；
                    // 立即 start_load 会读到一个还没建好的目录。
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
                self.dirty = true;
            }
            AiFileOp::Rename { from, to } => {
                let Some(src) = crate::ai::resolve_target(&dir, &from) else {
                    self.ops.push_msg("已忽略：源位置不在当前目录内".into(), true);
                    self.dirty = true;
                    return;
                };
                // `to` 只是名字时拼到源文件所在目录，避免跨目录移动。
                let base = src.parent().unwrap_or(&dir).to_path_buf();
                let Some(dst) = crate::ai::resolve_target(&base, &to) else {
                    self.ops.push_msg("已忽略：目标名不合法".into(), true);
                    self.dirty = true;
                    return;
                };
                if !src.exists() {
                    self.ops.push_msg(format!("找不到要重命名的项：{}", from.display()), true);
                } else if dst.exists() {
                    self.ops.push_msg(format!("已存在同名项：{}", to.display()), true);
                } else {
                    match crate::loader::core_rename(&src, &dst) {
                        Ok(()) => {
                            let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                            self.start_load(leaf, idx);
                        }
                        Err(e) => self.ops.push_msg(format!("重命名失败：{e}"), true),
                    }
                }
                self.dirty = true;
            }
            AiFileOp::Trash { paths } => {
                let mut targets = Vec::new();
                for p in &paths {
                    match crate::ai::resolve_target(&dir, p) {
                        Some(t) if t.exists() => targets.push(t),
                        Some(_) => {}
                        None => {
                            self.ops.push_msg(format!("已忽略目录外的路径：{}", p.display()), true);
                        }
                    }
                }
                if targets.is_empty() {
                    self.ops.push_msg("没有可删除的项目".into(), true);
                } else {
                    // 回收站语义：可还原，不是永久删除。
                    self.ops.submit(OpKind::Delete, targets, None);
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
                self.dirty = true;
            }
            AiFileOp::Navigate { path } => {
                let target = if path.is_absolute() { path } else { dir.join(path) };
                if crate::cloud::path::cloud_namespace_candidate(&target) {
                    match crate::cloud::path::open_path_plan(
                        &target, self.entry_is_dir(leaf, &target)) {
                        crate::cloud::path::OpenPathPlan::Navigate(target) => {
                            self.load_path(ctx, leaf, target, true);
                        }
                        crate::cloud::path::OpenPathPlan::Reject => {
                            self.reject_cloud_local_operation(ctx, &[target]);
                        }
                        crate::cloud::path::OpenPathPlan::Local(_) => unreachable!(),
                    }
                } else if target.is_dir() {
                    self.load_path(ctx, leaf, target, true);
                } else {
                    self.ops.push_msg(format!("目录不存在：{}", target.display()), true);
                }
                self.dirty = true;
            }
        }
        ctx.request_repaint();
    }

    /// 「新建」菜单所有条目的唯一落盘入口。虚拟页给出明确反馈而不是静默
    /// 什么都不做；成功后统一交给 pending_rename 选中并进入内联重命名。
    fn new_item(&mut self, ctx: &Context, leaf: u64, key: &str) {
        let dir = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
        if is_virtual(&dir) || dir.as_os_str().is_empty() {
            self.ops.push_msg("此位置不支持新建，请先进入一个本地磁盘文件夹".into(), true);
            self.dirty = true;
            return;
        }
        let Some(spec) = crate::newitem::find(key) else {
            self.ops.push_msg(format!("未知的新建类型：{key}"), true);
            self.dirty = true;
            return;
        };
        // 快捷方式交给 Windows 自己的向导（与资源管理器一致），向导会负责
        // 命名，ZenFile 不抢重命名焦点，只在完成后刷新目录。
        if spec.wizard {
            let ok = std::process::Command::new("rundll32.exe")
                .arg("appwiz.cpl,NewLinkHere")
                .arg(&dir)
                .spawn().is_ok();
            self.ops.push_msg(
                if ok { "已打开「创建快捷方式」向导".into() }
                else { "无法打开快捷方式向导".into() }, !ok);
            if ok {
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            self.dirty = true;
            return;
        }
        // 普通目录同步落盘（保持点击即刻进入重命名的手感）；只有需要 UAC
        // 时才把 ShellExecuteExW(runas) + 等待助手进程丢到后台线程。后者
        // 会阻塞数秒，留在 UI 线程里就是「点新建卡一下」。
        match crate::newitem::create_or_request(&dir, &spec) {
            Ok(crate::newitem::CreateStep::Done(target)) => {
                self.pending_rename = Some((leaf, target));
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            Ok(crate::newitem::CreateStep::Elevate(req)) => {
                let id = crate::newitem::spawn_elevate(req);
                self.pending_new.push((id, leaf));
                ctx.request_repaint();
            }
            Err(e) => self.ops.push_msg(e, true),
        }
        self.dirty = true;
    }

    /// 把回收站操作提交到 OpQueue，与复制/移动共用同一个进度窗口。
    fn start_recycle_job(&mut self, ctx: &Context, leaf: u64,
                         kind: crate::recycle::ActionKind, paths: Vec<PathBuf>) {
        if crate::recycle::action_busy() {
            self.ops.push_msg("回收站正在处理上一项操作，请稍候".into(), true);
            self.dirty = true;
            return;
        }
        let (count, total_bytes, _) = crate::recycle::summary();
        let n = match kind {
            crate::recycle::ActionKind::Empty => count,
            _ => paths.len(),
        };
        if n == 0 {
            self.ops.push_msg("没有需要处理的项目".into(), true);
            self.dirty = true;
            return;
        }
        let op = match kind {
            crate::recycle::ActionKind::Restore => crate::ops::OpKind::RecycleRestore,
            crate::recycle::ActionKind::Purge => crate::ops::OpKind::RecyclePurge,
            crate::recycle::ActionKind::Empty => crate::ops::OpKind::RecycleEmpty,
        };
        crate::recycle::set_op_busy(true);
        self.ops.submit_recycle(op, paths, n, total_bytes);
        self.dirty = true;
        ctx.request_repaint();
        let _ = leaf;
    }

    /// 回收后台提权新建的结果：成功后选中并进入内联重命名，失败弹提示。
    fn poll_new_jobs(&mut self, ctx: &Context) {
        if self.pending_new.is_empty() { return; }
        let mut done: Vec<(u64, Result<PathBuf, String>)> = Vec::new();
        self.pending_new.retain(|(id, leaf)| {
            match crate::newitem::take_result(*id) {
                None => true,
                Some(r) => { done.push((*leaf, r)); false }
            }
        });
        for (leaf, r) in done {
            match r {
                Ok(target) => {
                    // UAC 可能耗时数秒，用户期间也许已经切走。只在同一目录
                    // 才抢重命名焦点，否则留下一个永远等不到条目的悬挂状态。
                    let same_dir = target.parent().is_some_and(|parent| {
                        self.tree.pane(leaf)
                            .is_some_and(|p| p.tab().path == parent)
                    });
                    if same_dir {
                        self.pending_rename = Some((leaf, target));
                    }
                    let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                    self.start_load(leaf, idx);
                }
                Err(e) => self.ops.push_msg(e, true),
            }
            self.dirty = true;
        }
        // UAC 期间主窗口也要继续重绘（提示浮层、悬停等），否则看起来又像卡住。
        if self.pending_new.is_empty() { ctx.request_repaint(); }
        else { ctx.request_repaint_after(Duration::from_millis(50)); }
    }

    fn finish_load(&mut self, ctx: &Context, path: &Path) {
        self.search.clear();
        self.address = display_path(path);
        self.address_editing = false;
        self.dirty = true;
        ctx.request_repaint();
    }

    /// 打开一个**文件**的统一策略：始终使用此应用 → 阅读器（插件启用且
    /// 接管该类型）→ 软件自己的「打开方式」对话框。
    ///
    /// 最后一步刻意不直接 `open::that`：交给系统关联时，没关联的类型会
    /// 静默失败，用户看到「双击没反应」。弹自己的打开方式框，用户能自己
    /// 选程序，也能勾「始终使用此应用」下次直接走第一条。
    /// 所有入口（文件列表双击、收藏栏、快捷方式…）都必须走这里。
    fn open_file_by_policy(&mut self, ctx: &Context, path: PathBuf, leaf: u64) {
        use zenfile_core::model::reader_root;
        if self.reject_cloud_local_operation(ctx, std::slice::from_ref(&path)) { return; }
        if let Some(exe) = self.default_apps
            .get(&crate::openwith::ext_key(&path)).cloned() {
            let p2 = path;
            let _ = std::thread::Builder::new()
                .name("zenfile-open-with".into())
                .stack_size(256 * 1024)
                .spawn(move || { let _ = crate::openwith::launch(&exe, &p2); });
        } else if self.reader_active()
            && !crate::loader::reader_kind(&path).is_empty() {
            self.apply_one(ctx, Action::Navigate { leaf, path: reader_root(&path) });
        } else if is_direct_open_ext(&path) {
            // 快捷方式 / 程序 / 脚本 / 协议文件：它们本身就是要「执行」的
            // 东西，弹「选一个程序打开」反而不对，直接交系统处理。
            spawn_external_open(path);
        } else {
            // 普通数据文件、没有默认应用、阅读器也不接管：弹软件自己的
            // 打开方式框。之前静默交系统，没关联时等于「双击没反应」。
            self.apply_one(ctx, Action::OpenWith { path });
        }
    }

    fn apply_one(&mut self, ctx: &Context, a: Action) {
        self.last_activity = Instant::now();
        let cloud_paths = self.cloud_action_paths(&a);
        if self.reject_cloud_local_operation(ctx, &cloud_paths) { return; }
        let is_back = matches!(&a, Action::Back { .. });
        let is_cut = matches!(&a, Action::CutSel { .. });
        match a {
            Action::Navigate { leaf, path } => self.load_path(ctx, leaf, path, true),
            Action::Back { leaf } | Action::Forward { leaf } => {
                // 历史回退只改游标，不往 history 里再压一条；随后与正向导航
                // 共用同一套虚拟页装载逻辑。以前这里无条件调用 enums.start，
                // 遇到「::{ZENFILE-DEVICE}:…」这类 Shell 命名空间路径就会
                // 落到 std::fs::read_dir，报 os error 3。
                let next = {
                    let Some(p) = self.tree.pane(leaf) else { return; };
                    let t = p.tab();
                    let np = if is_back { t.hist_pos.saturating_sub(1) }
                        else { (t.hist_pos + 1).min(t.history.len().saturating_sub(1)) };
                    if np == t.hist_pos { return; }
                    np
                };
                let cur = self.tree.pane(leaf).map(|pane| pane.tab().path.clone()).unwrap_or_default();
                let tab_id = self.tree.pane(leaf).map(|pane| pane.tab().id);
                if let Some(p) = self.tree.pane_mut(leaf) { p.tab_mut().hist_pos = next; }
                let path = self.tree.pane(leaf)
                    .map(|p| p.tab().history[next].clone()).unwrap_or_default();
                let restore_parent = is_back && is_direct_parent(&cur, &path);
                let restore_scroll = if restore_parent && self.cfg.restore_up_scroll {
                    tab_id.and_then(|id| self.dir_scrolls.get(&(id, path.clone())).copied())
                } else { None };
                let restore_selection = (restore_parent && self.cfg.restore_up_selection)
                    .then_some(cur.clone());
                self.load_path(ctx, leaf, path.clone(), false);
                if restore_parent && self.tree.pane(leaf).is_some_and(|pane| pane.tab().path == path) {
                    if let Some(tab) = self.tree.pane_mut(leaf).map(|pane| pane.tab_mut()) {
                        if restore_scroll.is_some() || restore_selection.is_some() {
                            tab.view.restart_restore_animation();
                        }
                        tab.view.restore_scroll_offset = restore_scroll;
                        tab.view.restore_selection = restore_selection;
                    }
                }
            }
            Action::Up { leaf } => {
                let cur = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
                // 压缩包虚拟目录按包内层级向上；已在包根时回到压缩包所在
                // 的磁盘文件夹，而不是「此电脑」或一段无效路径。
                let up = if let Some((src, inner)) = archive_source(&cur) {
                    let root = archive_root(&src);
                    if inner.is_empty() {
                        src.parent().map(Path::to_path_buf).unwrap_or_else(this_pc_path)
                    } else {
                        let parts: Vec<&str> = inner.split('/').filter(|s| !s.is_empty()).collect();
                        if parts.len() <= 1 { root }
                        else { archive_child(&root, &parts[..parts.len() - 1].join("/")) }
                    }
                } else if let Some((name, id, inner)) = device_source(&cur) {
                    // 设备内向上：回到上一层；已在设备根时回「此电脑」。
                    let parts: Vec<&str> = inner.split('/').filter(|s| !s.is_empty()).collect();
                    if parts.is_empty() { this_pc_path() }
                    else { device_at(&name, &id, &parts[..parts.len() - 1].join("/")) }
                } else if is_virtual(&cur)
                    || cur.to_string_lossy().starts_with(VIRTUAL_DEVICE)
                {
                    // 残损的设备虚拟路径（缺 `|id|` 段，例如旧面包屑拆出来的
                    // 「::{ZENFILE-DEVICE}:Xiaomi 17」）不是有效页，向上只能回此电脑。
                    this_pc_path()
                }
                else { cur.parent().map(|p| p.to_path_buf()).unwrap_or_else(this_pc_path) };
                let tab_id = self.tree.pane(leaf).map(|pane| pane.tab().id);
                let restore_scroll = if self.cfg.restore_up_scroll {
                    tab_id.and_then(|id| self.dir_scrolls.get(&(id, up.clone())).copied())
                } else { None };
                let restore_selection = self.cfg.restore_up_selection.then_some(cur.clone());
                self.apply_one(ctx, Action::Navigate { leaf, path: up.clone() });
                if self.tree.pane(leaf).is_some_and(|pane| pane.tab().path == up) {
                    if let Some(tab) = self.tree.pane_mut(leaf).map(|pane| pane.tab_mut()) {
                        if restore_scroll.is_some() || restore_selection.is_some() {
                            tab.view.restart_restore_animation();
                        }
                        tab.view.restore_scroll_offset = restore_scroll;
                        tab.view.restore_selection = restore_selection;
                    }
                }
            }
            Action::Refresh { leaf } => {
                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                self.start_load(leaf, idx);
            }
            Action::NewTab { leaf, path } => {
                // A fresh tab always lands on "This PC"; cloning the current
                // path made a new tab opened from Settings unusable.
                let base = path.unwrap_or_else(this_pc_path);
                let id = self.next_id();
                let sort = self.active_tab().map(|t| t.view.sort).unwrap_or(SortKey::Name);
                // A new tab must not inherit the current directory's layout.
                let mode = self.dir_modes.get(&base).copied()
                    .unwrap_or(self.default_view_mode);
                let mut t = Tab::new(id, base.clone());
                t.view.sort = sort;
                t.view_mode = mode;
                let Some(p) = self.tree.pane_mut(leaf) else { return; };
                p.tabs.push(t);
                p.active = p.tabs.len() - 1;
                let idx = p.active;
                self.active_leaf = leaf;
                self.start_load(leaf, idx);
                self.address = display_path(&base);
                self.dirty = true;
            }
            Action::DuplicateTab { leaf, index } => {
                let path = self.tree.pane(leaf).and_then(|p| p.tabs.get(index)).map(|t| t.path.clone());
                if let Some(path) = path { self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) }); }
            }
            Action::NewWindow { path } => {
                let p = path.unwrap_or_else(|| self.active_tab()
                    .map(|t| t.path.clone()).unwrap_or_else(home_path));
                spawn_window(&p, self.window_rect);
            }
            Action::DetachTab { leaf, index } => {
                let Some(path) = self.tree.pane(leaf)
                    .and_then(|p| p.tabs.get(index)).map(|t| t.path.clone()) else { return; };
                spawn_window(&path, self.window_rect);
                // Moving the only tab out would leave an empty window; in that
                // case keep the tab and simply open an independent window.
                let count = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if count > 1 { self.apply_one(ctx, Action::CloseTab { leaf, index }); }
            }
            Action::ReorderTab { leaf, from, to } => {
                if let Some(p) = self.tree.pane_mut(leaf) {
                    if from < p.tabs.len() && to < p.tabs.len() && from != to {
                        let tab = p.tabs.remove(from);
                        p.tabs.insert(to, tab);
                        p.active = to;
                        self.address = display_path(&p.tabs[to].path);
                    }
                }
                self.dirty = true;
            }
            Action::RefreshTab { leaf, index } => { self.start_load(leaf, index); }
            Action::CopyTabPath { leaf, index } => {
                let text = self.tree.pane(leaf).and_then(|p| p.tabs.get(index))
                    .map(|t| t.path.to_string_lossy().into_owned()).unwrap_or_default();
                ctx.copy_text(text);
            }
            Action::ActivateRelative { leaf, delta } => {
                let n = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if n == 0 { return; }
                let cur = self.tree.pane(leaf).map(|p| p.active as i32).unwrap_or(0);
                let next = (cur + delta).rem_euclid(n as i32) as usize;
                self.apply_one(ctx, Action::ActivateTab { leaf, index: next });
            }
            Action::CloseTab { leaf, index } => {
                let count = self.tree.pane(leaf).map(|p| p.tabs.len()).unwrap_or(0);
                if count <= 1 {
                    self.apply_one(ctx, Action::CloseLeaf { leaf });
                    return;
                }
                if let Some(p) = self.tree.pane_mut(leaf) {
                    // The replay entry is pushed by the tab strip itself, which
                    // knows the tab's real screen rect. Keys/shortcuts close
                    // without a replay rather than animating a wrong position.
                    p.tabs.remove(index);
                    p.active = p.active.min(p.tabs.len() - 1);
                }
                let idx = self.tree.pane(leaf).unwrap().active;
                self.start_load(leaf, idx);
                self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                self.dirty = true;
            }
            Action::CloseOtherTabs { leaf, index } => {
                let keep = self.tree.pane(leaf).and_then(|p| p.tabs.get(index)).cloned();
                if let (Some(t), Some(p)) = (keep, self.tree.pane_mut(leaf)) {
                    p.tabs = vec![t];
                    p.active = 0;
                    self.start_load(leaf, 0);
                }
                self.dirty = true;
            }
            Action::CloseTabsRight { leaf, index } => {
                let mut reload = None;
                if let Some(p) = self.tree.pane_mut(leaf) {
                    if index + 1 < p.tabs.len() {
                        p.tabs.truncate(index + 1);
                        p.active = p.active.min(index);
                        reload = Some(p.active);
                    }
                }
                if let Some(i) = reload {
                    self.start_load(leaf, i);
                    self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                }
                self.dirty = true;
            }
            Action::ActivateTab { leaf, index } => {
                let Some(n) = self.tree.pane(leaf).map(|p| p.tabs.len()) else { return; };
                if n == 0 { return; }
                let idx = index.min(n - 1);
                let already = self.active_leaf == leaf
                    && self.tree.pane(leaf).map(|p| p.active) == Some(idx);
                if let Some(p) = self.tree.pane_mut(leaf) { p.active = idx; }
                self.active_leaf = leaf;
                // Clicking the tab that is already active must not re-enumerate
                // the directory (it used to replay the whole loading animation).
                if already { return; }
                self.start_load(leaf, idx);
                self.address = display_path(&self.tree.pane(leaf).unwrap().tab().path);
                self.search.clear();
                self.dirty = true;
            }
            Action::FocusLeaf { leaf } => { self.active_leaf = leaf; }
            Action::Split { leaf, axis } => {
                let path = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_else(home_path);
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, path.clone());
                t.view_mode = self.dir_modes.get(&path).copied()
                    .unwrap_or(self.default_view_mode);
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                self.tree.split_leaf(leaf, axis, pane);
                self.start_load(pane_id, 0);
                self.dirty = true;
            }
            Action::OpenInSplit { leaf, path } => {
                // 目标：文件夹→自己；软件内可打开的文件→阅读器页；其余→所在目录。
                let target = match self.split_target(leaf, &path) {
                    crate::cloud::path::SplitPathPlan::Navigate(path) => path,
                    crate::cloud::path::SplitPathPlan::Reader(path) => path,
                    crate::cloud::path::SplitPathPlan::Parent => {
                        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.clone())
                    }
                    crate::cloud::path::SplitPathPlan::Reject => {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                };
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, target);
                t.view_mode = self.default_view_mode;
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                // Axis::Horizontal = 沿水平方向切一刀 → 左右两个窗格（Axis::Vertical 是上下）。
                if self.tree.split_leaf(leaf, zenfile_core::model::Axis::Horizontal, pane) {
                    self.active_leaf = pane_id;
                    self.start_load(pane_id, 0);
                    self.dirty = true;
                }
            }
            Action::OpenInSplitSide { leaf, path, side } => {
                // 右键拖到窗格某条边：在该方向拆出新窗格。左/右用水平刀口，
                // 上/下用竖直刀口；左侧与上侧的新窗格必须排在前面，否则它
                // 会跑到源窗格右边 / 下面，方向就反了。
                use zenfile_core::model::Axis;
                let target = match self.split_target(leaf, &path) {
                    crate::cloud::path::SplitPathPlan::Navigate(path) => path,
                    crate::cloud::path::SplitPathPlan::Reader(path) => path,
                    crate::cloud::path::SplitPathPlan::Parent => {
                        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.clone())
                    }
                    crate::cloud::path::SplitPathPlan::Reject => {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                };
                let tab_id = self.next_id();
                let pane_id = self.next_id();
                let mut t = Tab::new(tab_id, target);
                t.view_mode = self.default_view_mode;
                if let Some(cur) = self.active_tab() {
                    t.view.sort = cur.view.sort;
                    t.view.desc = cur.view.desc;
                }
                let pane = Pane { id: pane_id, tabs: vec![t], active: 0 };
                let axis = if side <= 1 { Axis::Horizontal } else { Axis::Vertical };
                if self.tree.split_leaf(leaf, axis, pane) {
                    // 新窗格落在后侧（b）。左 / 上方向还要再把两半换位。
                    if side == 0 || side == 2 {
                        self.tree.swap_children_containing(pane_id);
                    }
                    ctx.data_mut(|m| m.insert_temp(
                        egui::Id::new("zf-swap-flash"), std::time::Instant::now()));
                    self.active_leaf = pane_id;
                    self.start_load(pane_id, 0);
                    self.dirty = true;
                    ctx.request_repaint();
                }
            }
            Action::SwapPanes { leaf } => {
                if self.tree.swap_children_containing(leaf) {
                    // 记一个时间戳，让分栏线闪一下，用户能看出「换了」。
                    ctx.data_mut(|m| m.insert_temp(
                        egui::Id::new("zf-swap-flash"),
                        std::time::Instant::now()));
                    self.dirty = true;
                    ctx.request_repaint();
                }
            }
            Action::CloseLeaf { leaf } => {
                if self.tree.leaf_count() <= 1 {
                    self.apply_one(ctx, Action::RequestClose);
                    return;
                }
                if let Some(survivor) = self.tree.close_leaf(leaf) {
                    self.active_leaf = survivor;
                    self.address = display_path(&self.tree.pane(survivor).unwrap().tab().path);
                }
                self.dirty = true;
            }
            Action::OpenEntry { leaf, path, new_tab } => {
                // Cloud paths are not Win32 paths. Decide only from the current
                // remote Entry before picker/archive/filesystem probes.
                if crate::cloud::path::cloud_namespace_candidate(&path) {
                    if crate::cloud::path::malformed_cloud_namespace(&path) {
                        self.reject_cloud_local_operation(ctx, &[path]);
                        return;
                    }
                    match self.entry_is_dir(leaf, &path) {
                        Some(true) => {
                            if new_tab {
                                self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) });
                            } else {
                                self.apply_one(ctx, Action::Navigate { leaf, path });
                            }
                        }
                        Some(false) => {
                            let entry = self.tree.pane(leaf).and_then(|pane| {
                                pane.tab()
                                    .view
                                    .entries
                                    .iter()
                                    .find(|entry| entry.path == path)
                                    .cloned()
                            });
                            let Some(spec) = entry.as_ref().and_then(cloud_download_spec) else {
                                self.ops.push_msg("云文件信息无效，无法下载".into(), true);
                                self.dirty = true;
                                return;
                            };
                            self.ops.submit_download(spec);
                            self.dirty = true;
                            ctx.request_repaint();
                        }
                        None => {
                            self.reject_cloud_local_operation(ctx, &[path]);
                        }
                    }
                    return;
                }
                // --pick：选中磁盘文件后把路径交给调用方并关闭选择器窗口。
                if self.picker_mode && path.is_file() {
                    let _ = std::fs::write(
                        std::env::temp_dir().join("zenfile-pick.txt"),
                        path.to_string_lossy().as_bytes());
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                // 便携设备内条目：目录在 Shell 命名空间下钻，文件通过
                // IStream 复制出来后在 ZenFile 内打开，绝不交给 Explorer。
                if let Some((name, id, inner)) = device_source(&path) {
                    let is_dir = self.tree.pane(leaf)
                        .and_then(|p| p.tab().view.entries.iter()
                            .find(|e| e.path == path).map(|e| e.is_dir))
                        .unwrap_or(false);
                    if is_dir {
                        self.apply_one(ctx, Action::Navigate { leaf, path });
                        return;
                    }
                    let leaf_name = inner.rsplit('/').next().unwrap_or(&name).to_owned();
                    let safe = leaf_name.replace(['/', '\\', ':', '|'], "_");
                    let dir = crate::portable::staging_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let target = dir.join(&safe);
                    let (dname, did, drel) = (name.clone(), id.clone(), inner.clone());
                    let t2 = target.clone();
                    let _ = std::thread::Builder::new()
                        .name("zenfile-device-export".into())
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            if crate::portable::export(&dname, &did, &drel, &t2).is_ok() {
                                spawn_external_open(t2);
                            }
                        });
                    self.shell_feedback = Some((true,
                        format!("正在从设备读取 {leaf_name}…")));
                    self.dirty = true;
                    return;
                }
                // 压缩包内条目：目录进入下一层，文件解压到临时目录后打开。
                if let Some((src, inner)) = archive_source(&path) {
                    let is_dir = self.tree.pane(leaf)
                        .and_then(|p| p.tab().view.entries.iter()
                            .find(|e| e.path == path).map(|e| e.is_dir))
                        .unwrap_or(false);
                    if is_dir {
                        // 平铺视图里点目录要落回该层的逐层浏览，否则画面
                        // 看起来没有变化（平铺本来就列了所有层级）。
                        self.archive_flat = false;
                        self.apply_one(ctx, Action::Navigate { leaf, path });
                    } else {
                        let safe = inner.replace(['/', '\\', ':'], "_");
                        let dir = std::env::temp_dir()
                            .join("ZenFileArchiveView")
                            .join(format!("{}_{safe}", std::process::id()));
                        let opts = archive_options(&self.plugin_registry, false);
                        if crate::loader::archive_extract(&src, &dir, &opts).is_ok() {
                            let target = dir.join(
                                inner.replace('/', std::path::MAIN_SEPARATOR_STR));
                            if target.is_dir() {
                                self.apply_one(ctx, Action::Navigate { leaf, path: target });
                            } else if target.exists() {
                                spawn_external_open(target);
                            } else {
                                self.archive_status = Some((false, "条目解压后未找到".to_owned()));
                            }
                        } else {
                            self.archive_status = Some((false, "无法解压该条目".to_owned()));
                        }
                    }
                    return;
                }
                // 磁盘上的压缩包：双击/回车直接打开为只读虚拟目录。
                if !path.is_dir() && crate::loader::archive_classify(&path).0 > 0 {
                    self.apply_one(ctx, Action::OpenArchive { path });
                    return;
                }
                if path.is_dir() || is_virtual(&path) {
                    if new_tab { self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) }); }
                    else { self.apply_one(ctx, Action::Navigate { leaf, path }); }
                } else {
                    self.open_file_by_policy(ctx, path, leaf);
                }
            }
            // 导航栏（收藏等）里的文件：没有「当前窗格」语义，打开到活动窗格。
            Action::OpenViaPolicy { path } => {
                let leaf = self.active_leaf;
                if crate::cloud::path::cloud_namespace_candidate(&path) {
                    match crate::cloud::path::open_via_policy_plan(
                        &path, self.entry_is_dir(leaf, &path)) {
                        crate::cloud::path::OpenPathPlan::Navigate(path) => {
                            self.apply_one(ctx, Action::Navigate { leaf, path });
                        }
                        crate::cloud::path::OpenPathPlan::Reject => {
                            self.reject_cloud_local_operation(ctx, &[path]);
                        }
                        crate::cloud::path::OpenPathPlan::Local(_) => unreachable!(),
                    }
                } else if path.is_dir() || is_virtual(&path) {
                    self.apply_one(ctx, Action::Navigate { leaf, path });
                } else {
                    self.open_file_by_policy(ctx, path, leaf);
                }
            }
            Action::OpenExternal { path } => { spawn_external_open(path); }
            Action::InvokeShellVerb { ctx, id } => {
                // 不清空快照：菜单关闭后的淡出残影仍要按同一套行渲染，否则
                // shell 子菜单入口会在淡出中途消失。下次右键 rebuild 时整体替换。
                let label = self.shell_menu.items.iter()
                    .find(|v| v.ctx == ctx && v.id == id)
                    .map(|v| v.label.clone())
                    .unwrap_or_default();
                if !self.shell_menu.invoke(ctx, id) {
                    // 之前是静默失败，用户只看到「点了没反应」。Shell 返回失败
                    // 时给出可见反馈，并带上条目名便于定位。
                    self.ops.push_msg(
                        format!("「{label}」未能执行，系统返回失败"), true);
                }
            }
            Action::OpenPortableDevice { id, name, leaf } => {
                // 在 ZenFile 内打开设备虚拟页，不再 ShellExecute 跳到 Explorer。
                let path = device_at(&name, &id, "");
                self.apply_one(ctx, Action::Navigate { leaf, path });
            }
            Action::OpenPortableExternal { id } => {
                // 仅当用户从右键菜单显式选择时才交给 Explorer。
                std::thread::Builder::new()
                    .name("zenfile-device-external".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { let _ = crate::devices::open_device(&id); })
                    .ok();
            }
            Action::OpenSelected { leaf } => {
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                // 回收站里回车 = 还原选中项，不去打开不存在的伪路径。
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    let paths: Vec<PathBuf> = sel.iter().map(|e| e.path.clone()).collect();
                    if !paths.is_empty() {
                        self.apply_one(ctx, Action::RecycleRestore { leaf, paths });
                    }
                    return;
                }
                if let Some(e) = sel.first() {
                    let path = e.path.clone();
                    let new_tab = false;
                    self.apply_one(ctx, Action::OpenEntry { leaf, path, new_tab });
                }
            }
            Action::SelectAll { leaf } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    let paths: Vec<PathBuf> = t.view.visible.iter().filter_map(|&i| t.view.entries.get(i)).map(|e| e.path.clone()).collect();
                    t.view.selection = paths.into_iter().collect();
                }
            }
            Action::SetSort(key) => {
                if let Some(t) = self.active_tab_mut() { t.view.sort = key; t.view.dirty = true; }
                self.dirty = true;
            }
            Action::ToggleSortDir => {
                if let Some(t) = self.active_tab_mut() { t.view.desc = !t.view.desc; t.view.dirty = true; }
                self.dirty = true;
            }
            Action::ReorderColumn { from, to } => {
                let next = self.current_columns().move_column(from, to);
                self.store_current_columns(next);
            }
            Action::ResizeColumn { id, width } => {
                let next = self.current_columns().set_width(id, width);
                self.store_current_columns(next);
            }
            Action::ToggleColumn(id) => {
                let next = self.current_columns().toggle_column(id);
                self.store_current_columns(next);
            }
            Action::ResetColumns => {
                if self.cfg.column_scope == 1 {
                    if ColumnConfig::default() != self.cfg.columns {
                        self.cfg.columns = ColumnConfig::default();
                        self.dirty = true;
                    }
                } else if let Some(path) = self.current_column_override() {
                    if self.dir_columns.remove(&path).is_some() {
                        self.dirty = true;
                    }
                }
            }
            Action::SetColumnScope(scope) => {
                let next = scope.min(1);
                if self.cfg.column_scope != next {
                    self.cfg.column_scope = next;
                    self.dirty = true;
                }
            }
            Action::SetViewMode(mode) => {
                // Only this directory is affected, and it is remembered for
                // when the user comes back to it.
                let path = self.active_tab().map(|t| t.path.clone());
                if let Some(t) = self.active_tab_mut() { t.view_mode = mode; }
                if let Some(p) = path { self.dir_modes.insert(p, mode); }
                self.dirty = true;
            }
            Action::SetZoom(z) => {
                self.cfg.zoom = z.clamp(0.7, 2.0);
                self.dirty = true;
            }
            Action::SetFilter { leaf, text } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    t.view.filter = text;
                    t.view.dirty = true;
                }
                self.dirty = true;
                self.spawn_recursive(leaf);
            }
            Action::CopySel { leaf } | Action::CutSel { leaf } => {
                let cut = is_cut;
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                self.clipboard.paths = sel.into_iter().map(|e| e.path).collect();
                self.clipboard.cut = cut;
                if !self.clipboard.paths.is_empty() {
                    crate::native_drag::write_file_clipboard(&self.clipboard.paths, cut);
                }
            }
            Action::ShowPropertiesSelected { leaf } => {
                let selected = self.selected_paths(leaf);
                let Some(path) = selected.into_iter().next() else { return; };
                self.apply_one(ctx, Action::ShowProperties { path });
            }
            Action::Paste { leaf } => {
                if let Some((paths, cut)) = crate::native_drag::read_file_clipboard() {
                    self.clipboard.paths = paths;
                    self.clipboard.cut = cut;
                }
                if self.clipboard.paths.is_empty() { return; }
                let dest = self.tree.pane(leaf).map(|p| p.tab().path.clone()).unwrap_or_default();
                if is_virtual(&dest) {
                    // 之前是静默 return；回收站/云盘等虚拟页里按 Ctrl+V 会
                    // 像按键失灵，明确告知更符合 Explorer 行为。
                    self.ops.push_msg("此位置不支持粘贴".into(), true);
                    return;
                }
                let src = self.clipboard.paths.clone();
                let cut = self.clipboard.cut;
                let mut conflicts = 0usize;
                for s in &src {
                    if let Some(name) = s.file_name() {
                        let candidate = dest.join(name);
                        // 剪切到源目录自身是无害 no-op，不算冲突。
                        if cut && candidate == *s { continue; }
                        if candidate.exists() { conflicts += 1; }
                    }
                }
                if conflicts > 0 {
                    // 目标已有同名项：挂起提交参数，等用户在模态弹窗里选择
                    // 替换 / 保留两者 / 跳过（对齐 Explorer「替换或跳过文件」）。
                    self.paste_pending = Some((dest, cut, src));
                    self.confirm = Some(ConfirmKind::PasteConflict { leaf, n: conflicts });
                    self.dirty = true;
                    ctx.request_repaint();
                    return;
                }
                let kind = if cut { OpKind::Move } else { OpKind::Copy };
                self.ops.submit_with_conflict(kind, src, Some(dest),
                    crate::ops::ConflictPolicy::KeepBoth);
                if cut { self.clipboard.paths.clear(); }
            }
            Action::DeleteSel { leaf } => {
                // 回收站页里的「删除」语义是永久删除，不是把伪路径再丢进回收站。
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    let paths: Vec<PathBuf> = self.tree.pane(leaf)
                        .map(|p| p.tab().view.selection.iter().cloned().collect())
                        .unwrap_or_default();
                    self.apply_one(ctx, Action::RecyclePurge { leaf, paths });
                    return;
                }
                let sel = self.tree.pane(leaf).map(|p| p.tab().view.selected_entries()).unwrap_or_default();
                if sel.is_empty() { return; }
                let paths: Vec<PathBuf> = sel.into_iter().map(|e| e.path).collect();
                self.ops.submit(OpKind::Delete, paths, None);
                self.need_refresh = true;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
            Action::CopyPaths(paths) => {
                self.clipboard.paths = paths;
                self.clipboard.cut = false;
                crate::native_drag::write_file_clipboard(&self.clipboard.paths, false);
            }
            Action::CutPaths(paths) => {
                self.clipboard.paths = paths;
                self.clipboard.cut = true;
                crate::native_drag::write_file_clipboard(&self.clipboard.paths, true);
            }
            Action::DeletePaths(paths) => {
                let paths: Vec<PathBuf> = paths
                    .into_iter().filter(|p| !is_virtual(p)).collect();
                if paths.is_empty() { return; }
                self.ops.submit(OpKind::Delete, paths, None);
                self.need_refresh = true;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
            Action::NewFolder { leaf } => self.new_item(ctx, leaf, "folder"),
            Action::NewFile { leaf } => self.new_item(ctx, leaf, "txt"),
            Action::NewItem { leaf, key } => self.new_item(ctx, leaf, &key),
            Action::SetDefaultNew { key } => {
                // 只接受菜单里真实存在的类型，避免删掉类型后残留一个指向
                // 不存在条目的默认值（主区会静默退回空白文件，看起来像失灵）。
                self.default_new = key.filter(|k| {
                    self.new_menu.iter().any(|e| &e.key == k)
                });
                self.dirty = true;
            }
            Action::EditNewMenu => {
                // 就地编辑：菜单必须留着，编辑态由 new_menu_body 自己切换。
                if self.new_menu_editor.is_none() {
                    self.new_menu_editor = Some(NewMenuEditor {
                        items: self.new_menu.clone(),
                        // 「取消」要还原到进编辑之前，所以先留一份快照。
                        backup: self.new_menu.clone(),
                        // 旧的位置表留着会让刚打开的菜单播一轮无意义的滑动。
                        prev: Default::default(),
                        ..Default::default()
                    });
                }
                self.dirty = true;
            }
            Action::CloseNewMenuEditor => {
                // 「完成」只是退出编辑态回到类型面板，菜单本身不动。
                if let Some(ed) = self.new_menu_editor.take() {
                    self.new_menu = ed.items;
                }
                self.dirty = true;
            }
            Action::MoveNewMenuEntry { from, to } => {
                // 浏览态直接拖格子的落点提交；索引越界/原位不动都算无操作。
                if crate::newitem::move_entry_to(&mut self.new_menu, from, to) {
                    self.dirty = true;
                }
            }
            Action::OpenRecycleBin { leaf } => {
                self.apply_one(ctx, Action::Navigate { leaf, path: recycle_path() });
            }
            Action::RecycleRefresh { leaf } => {
                crate::recycle::refresh(true);
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(120));
                let _ = leaf;
            }
            Action::RecycleRestore { leaf, paths } => {
                self.start_recycle_job(ctx, leaf,
                    crate::recycle::ActionKind::Restore, paths);
            }
            Action::RecyclePurge { leaf, paths } => {
                // 永久删除不可撤销：与「清空回收站」一致，先过模态确认。
                self.purge_pending = Some(paths);
                let n = self.purge_pending.as_ref().map(|v| v.len()).unwrap_or(0);
                self.confirm = Some(ConfirmKind::RecyclePurge { leaf, n });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RecyclePurgeConfirm { leaf } => {
                self.confirm = None;
                let paths = self.purge_pending.take().unwrap_or_default();
                if !paths.is_empty() {
                    self.start_recycle_job(ctx, leaf,
                        crate::recycle::ActionKind::Purge, paths);
                }
            }
            Action::PasteReplace { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::Replace);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::PasteKeepBoth { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::KeepBoth);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::PasteSkip { leaf } => {
                self.confirm = None;
                if let Some((dest, cut, src)) = self.paste_pending.take() {
                    let kind = if cut { OpKind::Move } else { OpKind::Copy };
                    self.ops.submit_with_conflict(kind, src, Some(dest),
                        crate::ops::ConflictPolicy::Skip);
                    if cut { self.clipboard.paths.clear(); }
                }
                let _ = leaf;
            }
            Action::RecycleEmpty { leaf } => {
                // 改成明确的模态确认弹窗，不再用「6 秒内再点一次」。
                self.confirm = Some(ConfirmKind::RecycleEmpty { leaf });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RecycleEmptyConfirm { leaf } => {
                self.confirm = None;
                self.start_recycle_job(ctx, leaf,
                    crate::recycle::ActionKind::Empty, Vec::new());
            }
            Action::CloseConfirm => {
                self.confirm = None;
                // 取消时一并释放挂起的提交参数，避免下次弹窗拿到旧数据。
                self.paste_pending = None;
                self.purge_pending = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RenameStart { leaf, path } => {
                let one = path.or_else(|| self.tree.pane(leaf).and_then(|p| {
                    let t = p.tab();
                    if t.view.selection.len() == 1 { t.view.selection.iter().next().cloned() } else { None }
                }));
                if let Some(target) = one {
                    // Pin the selection to the exact item being renamed.
                    if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                        t.view.selection.clear();
                        t.view.selection.insert(target.clone());
                    }
                    let name = target.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    self.rename = Some((leaf, 0, name, true));
                    self.rename_path = Some(target);
                }
            }
            Action::Rename { leaf, new_name } => {
                let trimmed = new_name.trim().to_owned();
                let path = self.rename_path.clone().or_else(|| self.tree.pane(leaf).and_then(|p| {
                    let t = p.tab();
                    if t.view.selection.len() == 1 { t.view.selection.iter().next().cloned() } else { None }
                }));
                let invalid = trimmed.is_empty()
                    || trimmed.chars().count() > 255
                    || trimmed.ends_with('.')
                    || trimmed.chars().any(|c| c.is_control())
                    || trimmed.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']);
                if let Some(path) = path {
                    let name = path.file_name()
                        .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    if invalid {
                        self.fail_rename(ctx, &path, &name, &trimmed,
                            "名称无效：不能为空 / 不能以句点结尾 / 不超过 255 字符，且不能包含 \\ / : * ? \" < > |".into());
                        self.ops.push_msg("名称无效".into(), true);
                    } else {
                        let target = path.with_file_name(&trimmed);
                        if target != path {
                            if let Err(e) = crate::loader::core_rename(&path, &target) {
                                self.fail_rename(ctx, &path, &name, &trimmed, e.to_string());
                                self.ops.push_msg(format!("重命名失败：{e}"), true);
                            } else {
                                self.rename_error = None;
                                let idx = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                                self.start_load(leaf, idx);
                            }
                        }
                    }
                }
                self.rename = None;
                self.rename_path = None;
            }
            Action::DismissRenameError => { self.rename_error = None; }
            Action::UnlockFile { path } => {
                let res = crate::filelock::unlock(&path);
                match &res {
                    Ok(msg) => { self.ops.push_msg(msg.clone(), false); self.refresh_all(); }
                    Err(msg) => { self.ops.push_msg(msg.clone(), true); }
                }
                // 占用状态刚被改过：下一次右键必须重新探测，不能拿旧缓存。
                crate::lockprobe::invalidate(&path);
                set_prop_status(self, res);
                // An open Properties window must not keep showing holders
                // that were just terminated from the context menu.
                self.apply_one(ctx, Action::RefreshFileHolders);
            }
            Action::UnlockAndRetryRename => {
                if let Some(mut f) = self.rename_error.clone() {
                    match crate::filelock::unlock(&f.path) {
                        Ok(msg) => {
                            self.ops.push_msg(msg, false);
                            crate::lockprobe::invalidate(&f.path);
                            let target = f.path.with_file_name(&f.new_name);
                            match crate::loader::core_rename(&f.path, &target) {
                                Ok(()) => {
                                    self.rename_error = None;
                                    self.refresh_all();
                                }
                                Err(e) => {
                                    f.error = format!("重试仍然失败：{e}");
                                    f.holders = crate::filelock::describe(&f.path);
                                    self.rename_error = Some(f);
                                }
                            }
                        }
                        Err(e) => {
                            f.error = e.clone();
                            f.holders = crate::filelock::describe(&f.path);
                            self.rename_error = Some(f);
                            self.ops.push_msg(e, true);
                        }
                    }
                }
            }
            Action::RefreshIconCache { path } => {
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self,
                                Ok("图标缓存已清空，正在重新加载".into()));
            }
            Action::ShowMenu { menu, pos } => {
                self.menu = Some((menu, Pos2::new(pos.0, pos.1)));
                self.submenu = None;
        self.submenu_pinned = false;
                self.submenu_rect = None;
                self.menu_seq = self.menu_seq.wrapping_add(1);
            }
            Action::CloseMenu => {
                self.menu = None;
                self.submenu = None;
                self.submenu_pinned = false;
            }
            Action::ToggleTheme => {
                // Start a cross-fade from the currently displayed palette to
                // the new one; update() drives the interpolation each frame.
                let next = Theme::load(!self.theme_target.dark, &crate::loader::paths().assets);
                        self.theme_from = Some(self.theme);
                self.theme_target = next;
                self.theme_start = Instant::now();
                self.dirty = true;
                let _ = ctx;
            }
            Action::ToggleNav => {
                self.cfg.layout.toggle_kind(LayoutKind::NavPane, LayoutDock::Left);
                self.dirty = true;
            }
            Action::TogglePcExpand => { self.cfg.pc_expanded = !self.cfg.pc_expanded; self.dirty = true; }
            Action::ToggleFavExpand => { self.cfg.fav_expanded = !self.cfg.fav_expanded; self.dirty = true; }
            Action::PinFavorite(path) => {
                pin_favorite(&mut self.favorites, &path);
                self.dirty = true;
            }
            Action::MoveFavorite { path, delta } => {
                if move_favorite(&mut self.favorites, &path, delta) { self.dirty = true; }
            }
            Action::StageAdd { paths } => {
                for path in paths {
                    if is_virtual(&path) { continue; }
                    if self.staging.contains(&path) { continue; }
                    // Newest first: the flyout only shows five rows, so a
                    // freshly dropped file must be visible without scrolling.
                    self.staging.insert(0, path);
                }
                // Bounded so a huge selection cannot bloat state.json.
                while self.staging.len() > 60 { self.staging.pop(); }
                // Open the right-hand flyout so the drop has visible feedback.
                self.stage_panel_open = true;
                self.dirty = true;
            }
            Action::StageRemove { path } => {
                self.staging.retain(|x| x != &path);
                self.dirty = true;
            }
            Action::StagePin { path } => {
                if let Some(i) = self.staging.iter().position(|x| x == &path) {
                    if i > 0 {
                        let p = self.staging.remove(i);
                        self.staging.insert(0, p);
                        self.dirty = true;
                    }
                }
            }
            Action::StageClear => { self.staging.clear(); self.dirty = true; }
            Action::ToggleStagePanel => {
                self.stage_panel_open = !self.stage_panel_open;
                self.dirty = true;
            }
            Action::OpenStaged { path } => {
                if path.is_dir() {
                    self.apply_one(ctx, Action::Navigate { leaf: self.active_leaf, path });
                } else {
                    let _ = open::that(&path);
                }
            }
            Action::SetSettingsSection(idx) => {
                self.settings_section = idx.min(crate::ui::SETTINGS_SECTION_COUNT - 1);
                self.press.settings_page_scroll = 0.0;
                // 从搜索结果点某一行跳过来时，搜索串必须一起清掉：留着它的话
                // 页面下一帧又会被渲染成「搜索结果」，看起来像跳到了一个空页。
                // 清空后 `searching` 变 false，分区内容正常铺开。
                crate::ui::clear_settings_search(ctx);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::OpenWithCurrent { leaf } => {
                let path = self.press.context_path.clone().or_else(|| {
                    self.tree.pane(leaf).and_then(|p| p.tab().view
                        .selected_entries().first().map(|e| e.path.clone()))
                });
                if let Some(p) = path.filter(|p| p.is_file()) {
                    self.apply_one(ctx, Action::OpenWith { path: p });
                }
            }
            Action::OpenWith { path } => {
                self.open_with = Some(crate::openwith::Dialog::new(path));
                self.dirty = true;
            }
            Action::OpenWithClose => { self.open_with = None; }
            Action::OpenWithPick(i) => {
                if let Some(d) = self.open_with.as_mut() {
                    d.selected = i.min(d.choices.len().saturating_sub(1));
                }
            }
            Action::OpenWithToggleAlways => {
                if let Some(d) = self.open_with.as_mut() { d.always = !d.always; }
            }
            Action::OpenWithBrowse => {
                // No OS common dialog: use the ZenFile picker for every
                // "browse for an application" request.
                //
                // 旧实现在这里同步 `pick_sync`（`while … sleep(40ms)`，最长
                // 600 s）→ UI 线程不返回、主窗口「(未响应)」、选择器也拿不到
                // 前台焦点。现在只发起请求，结果由 `poll_ui_picks` 取回并落进
                // `open_with` 的候选列表。
                self.start_ui_pick(PickSlot::OpenWith);
            }
            Action::OpenWithConfirm => {
                if let Some(d) = self.open_with.take() {
                    if let Some(c) = d.chosen() {
                        let exe = c.exe.clone();
                        let path = d.path.clone();
                        if d.always {
                            self.default_apps.insert(
                                crate::openwith::ext_key(&path), exe.clone());
                            self.dirty = true;
                        }
                        let _ = std::thread::Builder::new()
                            .name("zenfile-open-with".into())
                            .stack_size(256 * 1024)
                            .spawn(move || { let _ = crate::openwith::launch(&exe, &path); });
                    }
                }
            }
            Action::HideOperationWindow { id } => {
                self.hidden_op_windows.insert(id);
            }
            Action::OpenInReader { path } => {
                if self.reader_active() {
                    let leaf = self.active_leaf;
                    self.apply_one(ctx, Action::Navigate {
                        leaf, path: reader_root(&path) });
                } else { spawn_external_open(path); }
            }
            Action::SetReaderEncoding(enc) => {
                self.reader_enc = enc;
                if let Some(src) = self.active_tab()
                    .and_then(|t| reader_source(&t.path)) {
                    self.load_reader_doc(&src);
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ToggleReaderView => {
                self.apply_one(ctx, Action::SetReaderView(
                    if self.reader_view == 0 { 1 } else { 0 }));
            }
            Action::SetReaderFont(f) => {
                self.reader_font = f.clamp(11.0, 28.0);
                self.dirty = true;
            }
            Action::SetReaderView(v) => {
                // 只有两个预览模式：0 排版、1 源码（源码本身即可直接编辑）。
                if v == 0 {
                    self.flush_reader_edit(ctx, true);
                    self.reader_edit = None;
                    self.reader_view = 0;
                    if let Some(src) = self.active_tab()
                        .and_then(|t| reader_source(&t.path)) {
                        self.load_reader_doc(&src);
                    }
                } else {
                    self.reader_view = 1;
                    if self.reader_edit.is_none() {
                        if let Some(doc) = self.reader_doc.clone() {
                            self.reader_edit = Some(ReaderEdit::new(&doc));
                        }
                    }
                }
                self.reader_inline = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderEdit(on) => {
                self.apply_one(ctx, Action::SetReaderView(if on { 1 } else { 0 }));
            }
            Action::ReaderSaveNow => {
                self.flush_reader_edit(ctx, true);
                self.dirty = true;
            }
            Action::ReaderInsert(text) => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() { e.insert(&text, None); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderWrap { before, after } => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() { e.wrap(&before, &after); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderSelectAll => {
                self.ensure_reader_edit();
                if let Some(e) = self.reader_edit.as_mut() {
                    let n = e.text.chars().count();
                    e.caret = (0, n);
                    e.sync_caret = true;
                }
                ctx.request_repaint();
            }
            Action::SetReaderImagePicker(on) => {
                self.reader_image_picker = on;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderTab(t) => {
                self.reader_tab = t.min(3);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetReaderAutoSave(on) => {
                self.plugin_registry.set_setting_value(
                    "zenfile.reader", "auto_save", if on { "1" } else { "0" });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderExport(fmt) => {
                let Some(doc) = self.reader_doc.clone() else { return; };
                let text = self.reader_edit.as_ref()
                    .map(|e| e.text.clone()).unwrap_or_else(|| doc.text.clone());
                let stem = doc.path.file_stem()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "document".into());
                let ext = match fmt.as_str() {
                    "pdf" => "pdf", "html" => "html", "txt" => "txt", _ => "md",
                };
                let dir = doc.path.parent()
                    .map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
                let mut out = dir.join(format!("{stem}.{ext}"));
                // 导出到同格式时不能覆盖原文件（例如 .md -> .md）。
                if out == doc.path {
                    out = dir.join(format!("{stem}_export.{ext}"));
                }
                let result = crate::loader::reader_export(&text, &fmt, &out, &dir);
                self.reader_export_status = Some(match result {
                    Ok(n) => (true, format!("已导出 {} ({n} B)",
                        out.file_name().unwrap_or_default().to_string_lossy())),
                    Err(e) => (false, e),
                });
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::StartReaderInline { block, ln, text } => {
                self.reader_inline = Some((block, ln, text, true));
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderInlineChange(text) => {
                let (idx, ln) = match self.reader_inline.as_ref() {
                    Some((i, l, _, _)) => (*i, *l),
                    None => return,
                };
                let Some(doc) = self.reader_doc.as_mut() else { return; };
                let mut lines: Vec<String> = doc.text.split('\n')
                    .map(|v| v.to_owned()).collect();
                let end = doc.blocks.get(idx + 1)
                    .and_then(|q| q.get("ln")).and_then(|v| v.as_u64())
                    .map(|n| (n as usize).min(lines.len()))
                    .unwrap_or(lines.len());
                let lo = ln.min(lines.len());
                let hi = end.max(lo).min(lines.len());
                let replacement: Vec<String> = text.split('\n')
                    .map(|v| v.to_owned()).collect();
                lines.splice(lo..hi, replacement);
                doc.text = lines.join("\n");
                // 实时保存：不重排 blocks，避免编辑过程中块索引漂移。
                let _ = crate::loader::reader_save(&doc.path, &doc.text, &doc.enc);
                if let Some(e) = self.reader_edit.as_mut() {
                    e.text = doc.text.clone();
                    e.state = SaveState::Saved;
                    e.saved_at = Some(Instant::now());
                }
                if let Some(x) = self.reader_inline.as_mut() { x.2 = text; }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CancelReaderInline => {
                self.reader_inline = None;
                // 草稿已实时写盘；退出时重新解析块结构保持一致。
                if let Some(src) = self.active_tab()
                    .and_then(|t| reader_source(&t.path)) {
                    self.load_reader_doc(&src);
                }
                ctx.request_repaint();
            }
            Action::ApplyReaderInline(new_text) => {
                let Some((idx, ln, _, _)) = self.reader_inline.take() else { return; };
                let Some(doc) = self.reader_doc.as_mut() else { return; };
                let mut lines: Vec<String> = doc.text.split('\n')
                    .map(|s| s.to_owned()).collect();
                let end = doc.blocks.get(idx + 1)
                    .and_then(|b| b.get("ln")).and_then(|v| v.as_u64())
                    .map(|n| (n as usize).min(lines.len()))
                    .unwrap_or(lines.len());
                let lo = ln.min(lines.len());
                let hi = end.max(lo).min(lines.len());
                let replacement: Vec<String> = new_text.split('\n')
                    .map(|s| s.to_owned()).collect();
                lines.splice(lo..hi, replacement);
                doc.text = lines.join("\n");
                doc.blocks = if doc.kind == "markdown" {
                    crate::loader::reader_blocks(&doc.text)
                } else { Vec::new() };
                let _ = crate::loader::reader_save(&doc.path, &doc.text, &doc.enc);
                if let Some(e) = self.reader_edit.as_mut() {
                    e.text = doc.text.clone();
                    e.state = SaveState::Saved;
                    e.saved_at = Some(Instant::now());
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ReaderClipboard(op) => {
                self.ensure_reader_edit();
                let Some(e) = self.reader_edit.as_mut() else { return; };
                let (a, b) = if e.caret.0 <= e.caret.1 {
                    (e.caret.0, e.caret.1)
                } else { (e.caret.1, e.caret.0) };
                let chars: Vec<char> = e.text.chars().collect();
                let (a, b) = (a.min(chars.len()), b.min(chars.len()));
                match op {
                    0 | 1 => {
                        let picked: String = chars[a..b].iter().collect();
                        if !picked.is_empty() {
                            ctx.copy_text(picked.clone());
                            if op == 1 { e.text = chars[..a].iter()
                                .chain(chars[b..].iter()).collect();
                                e.caret = (a, a); e.sync_caret = true; e.mark_dirty(); }
                        }
                    }
                    _ => {
                        let pasted = {
                            #[cfg(target_os = "windows")]
                            { arboard::Clipboard::new().ok()
                                .and_then(|mut c| c.get_text().ok()).unwrap_or_default() }
                            #[cfg(not(target_os = "windows"))]
                            { String::new() }
                        };
                        if !pasted.is_empty() { e.insert(&pasted, None); }
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::TogglePluginEnabled(id) => {
                if !self.plugin_disabled.remove(&id) {
                    self.plugin_disabled.insert(id);
                }
                self.reload_plugins();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleAiPanel => {
                // 配置从插件设置读回；改了之后 dirty 会触发写回。
                let (providers, active) = crate::ai::settings(&self.plugin_registry);
                self.ai.providers = providers;
                self.ai.active = active;
                self.ai.allow_ops = crate::ai::settings_allow_ops(&self.plugin_registry);
                self.ai.toggle();
                ctx.request_repaint();
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            Action::OpenUrl(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    let _ = open::that(&url);
                }
            }
            Action::RunAiOp(op) => self.run_ai_op(ctx, op),
            Action::PickAiAttachments => {
                for p in crate::ai::pick_attachments() {
                    self.ai.attach(p);
                }
                ctx.request_repaint();
            }
            Action::UninstallPlugin(id) => {
                if self.plugin_detail.as_deref() == Some(id.as_str()) {
                    self.plugin_detail = None;
                }
                self.plugin_uninstalled.insert(id);
                self.reload_plugins();
                self.flush_state();
            }
            Action::RestorePlugin(id) => {
                self.plugin_uninstalled.remove(&id);
                self.reload_plugins();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ShowFolderVerbConfirm => {
                self.confirm = Some(ConfirmKind::FolderOpenVerb);
                ctx.request_repaint();
            }
            Action::SetFolderOpenMode(mode) => {
                // 从风险确认卡片点「仍要启用」进来：先把卡片收掉。
                if matches!(self.confirm, Some(ConfirmKind::FolderOpenVerb)) {
                    self.confirm = None;
                }
                let old_mask = self.shell_mask;
                let old_mode = self.cfg.folder_open_mode;
                let mode = mode.min(3);
                // 模式位 8-9 与 bit0 一起维护，mask 是注册表侧的唯一真相。
                self.shell_mask = crate::loader::with_folder_mode(self.shell_mask, mode);
                self.cfg.folder_open_mode = mode;
                if !self.apply_shell_now() {
                    self.shell_mask = old_mask;
                    self.cfg.folder_open_mode = old_mode;
                }
                // 模式 3 的实现在代理里：把模式同步给代理配置并确保它在跑。
                self.sync_win_e_agent_config();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleShellBit(i) => {
                // bit0 是「接管文件夹打开」的三态开关，必须走下拉菜单与
                // 模式位，不能简单异或——否则会留下 bit0 开、模式位为 0 的
                // 半状态（虽然会被当成默认动词，但 UI 与下拉会对不上）。
                if i == 0 {
                    let cur = self.cfg.folder_open_mode;
                    let next = if cur == 0 { 1 } else { 0 };
                    self.apply_one(ctx, Action::SetFolderOpenMode(next));
                    return;
                }
                let (old_mask, old_assoc) = (self.shell_mask, self.shell_assoc);
                // 1..7 = 接管位（含系统文件选择框、Win+E、打开文件夹），
                // 8..12 = 文件打开方式分组。
                if i < 8 { self.shell_mask ^= 1u32 << i; }
                else if i < 13 { self.shell_assoc ^= 1u32 << (i - 8); }
                // 开关即生效：不写入注册表就会「重启后看着是开的、实际没接管」。
                if !self.apply_shell_now() {
                    self.shell_mask = old_mask;
                    self.shell_assoc = old_assoc;
                }
                self.flush_state();
                ctx.request_repaint();
            }
            a @ (Action::TogglePickHotkey | Action::TogglePickAutoEnter
                 | Action::TogglePickHook) => {
                let mut c = crate::pickagent::load_config();
                match a {
                    Action::TogglePickHotkey => c.enable_hotkey = !c.enable_hotkey,
                    Action::TogglePickAutoEnter => c.auto_enter = !c.auto_enter,
                    Action::TogglePickHook => c.enable_hook = !c.enable_hook,
                    _ => unreachable!(),
                }
                let _ = crate::pickagent::save_config(&c);
                if self.shell_mask & 16 == 0 {
                    self.shell_feedback = Some((false,
                        "请先打开「文件选择接管」总开关".into()));
                }
                ctx.request_repaint();
            }
            Action::SetShellIcons(v) => {
                let old = self.shell_icons;
                self.shell_icons = v.min(2);
                if !self.apply_shell_now() { self.shell_icons = old; }
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ApplyShellIntegration => {
                let _ = self.apply_shell_now();
                self.flush_state();
                ctx.request_repaint();
            }
            Action::RestoreShellIntegration => {
                self.shell_feedback = Some(match crate::loader::shellint_restore() {
                    Ok(()) => {
                        self.shell_mask = 0;
                        self.shell_assoc = 0;
                        self.shell_icons = 0;
                        self.shell_applied = 0;
                        self.shell_pending = false;
                        (true, "已全部还原系统默认".to_owned())
                    }
                    Err(e) => (false, e),
                });
                self.flush_state();
                ctx.request_repaint();
            }
            Action::SetPluginSubPage(idx) => {
                self.plugin_subpage = idx.min(1);
                self.plugin_detail = None;
                self.press.settings_page_scroll = 0.0;
                self.dirty = true;
            }
            Action::SetPluginDetail(id) => {
                self.plugin_detail = id;
                // 独立整页每次从顶部开始，不继承列表的滚动位置。
                self.press.settings_page_scroll = 0.0;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::ToggleSystem => {
                self.show_system = !self.show_system;
                self.dirty = true;
            }
            Action::ToggleVisualHidden => {
                self.cfg.visual_hidden = !self.cfg.visual_hidden;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleVisualSystem => {
                self.cfg.visual_system = !self.cfg.visual_system;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleVisualNtfs => {
                self.cfg.visual_ntfs = !self.cfg.visual_ntfs;
                self.flush_state();
                ctx.request_repaint();
            }
            Action::ToggleArchiveFlat => {
                self.archive_flat = !self.archive_flat;
                let info = self.active_tab()
                    .and_then(|t| archive_source(&t.path));
                if let Some((src, inner)) = info {
                    let leaf = self.active_leaf;
                    // 切换视图必须先清空旧条目，否则 push_batch 会把上一层的
                    // 内容追加在后面，平铺视图里就会出现两套混排的行。
                    if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                        t.view.begin_load(u64::MAX);
                    }
                    self.load_archive_view(leaf, &src, &inner);
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CopyText(text) => {
                ctx.copy_text(text.clone());
                self.press.copied_flash = Some((format!("已复制：{text}"), Instant::now()));
            }
            Action::SetIndexMode(on) => {
                let want = on && self.index_plugin_enabled();
                if want != self.index_mode {
                    self.index_mode = want;
                    let leaf = self.active_leaf;
                    self.spawn_recursive(leaf);
                    self.reindex_dirty();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::RebuildIndex => {
                let _ = crate::loader::index_rebuild();
                self.index_build_at = Instant::now();
                self.refresh_index_status();
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
                ctx.request_repaint();
            }
            Action::ClearIndex => {
                // 不在 UI 线程里清空（旧实现会在这里无限等插件锁 → 主窗口
                // 永久「未响应」）。只置「进行中」并起工作线程，界面立刻显示
                // 「正在清空…」，结果由 `poll_index_ops` 每帧非阻塞取回。
                self.start_index_clear();
                ctx.request_repaint();
            }
            Action::ClearCaches => {
                self.icons.clear();
                // Explicit "clear caches" is the one place the on-disk
                // thumbnail store should go too; icon changes only need the
                // in-memory textures dropped.
                self.thumbs.clear_all();
                self.prop_thumbs.clear_all();
                self.previews.clear();
                self.dirty = true;
            }
            Action::UnloadIdlePlugins => {
                self.plugin_registry.unload_idle();
                self.dirty = true;
            }
            Action::ShellTakeover(on) => {
                // 注册表写入是同步的 Win32 调用，但只在用户点按钮时发生一次，
                // 不值得为它开线程。结果通过 Toast 反馈，失败原因写进
                // shell.log（GUI 子系统没有控制台）。
                #[cfg(all(windows, feature = "shell"))]
                {
                    let result = if on {
                        std::env::current_exe()
                            .map_err(|e| format!("{e}"))
                            .and_then(|exe| crate::shellmode::registry::apply(&exe))
                            .map(|()| "已接管登录外壳，下次登录生效".to_string())
                    } else {
                        crate::shellmode::registry::restore()
                            .map(|()| "已还原登录外壳".to_string())
                    };
                    match result {
                        Ok(msg) => crate::notify::push(msg, false),
                        Err(e) => {
                            crate::shellmode::guard::log(&format!("registry takeover failed: {e}"));
                            crate::notify::push(format!("登录外壳操作失败：{e}"), true);
                        }
                    }
                }
                #[cfg(not(all(windows, feature = "shell")))]
                {
                    let _ = on;
                }
                self.dirty = true;
            }
            Action::OpenPreview(path) => {
                let entry = self.active_tab().and_then(|t| {
                    if t.view.selection.contains(&path) {
                        t.view.entries.iter().find(|e| e.path == path).cloned()
                    } else { None }
                }).or_else(|| {
                    self.active_tab().and_then(|t| {
                        t.view.entries.iter().find(|e| e.path == path).cloned()
                    })
                });
                if let Some(entry) = entry {
                    self.preview = Some(crate::ui::PreviewState {
                        entry, born: std::time::Instant::now(), closing: None,
                    });
                }
                self.dirty = true;
            }
            Action::ClosePreview => {
                // 不是立刻消失：先进入淡出，播完由 update 里的定时回收真正移除。
                if let Some(p) = self.preview.as_mut() {
                    if p.closing.is_none() { p.closing = Some(std::time::Instant::now()); }
                }
                self.dirty = true;
            }
            Action::SetPreviewKey(code) => {
                self.cfg.preview_key = code;
                self.preview_capture = false;
                self.dirty = true;
            }
            Action::CapturePreviewKey(on) => { self.preview_capture = on; self.dirty = true; }
            Action::ToggleHoverPreview => {
                self.cfg.hover_preview = !self.cfg.hover_preview;
                self.dirty = true;
            }
            Action::ToggleDialogBar => {
                // 老动作保留：等价于在 1 / 0 之间切换。
                self.cfg.dialog_mode = if self.cfg.dialog_mode == 0 { 1 } else { 0 };
                self.dirty = true;
            }
            Action::SetDialogMode(mode) => {
                self.cfg.dialog_mode = mode.min(2);
                sync_dialog_hook(self);
                self.dirty = true;
            }
            Action::AddInjectDir => {
                if let Some(dir) = crate::inject::choose_folder() {
                    if !self.inject_dirs.iter().any(|p| p == &dir) {
                        self.inject_dirs.push(dir);
                        rescan_inject(self);
                        self.dirty = true;
                    }
                }
            }
            Action::RemoveInjectDir(i) => {
                if i < self.inject_dirs.len() { self.inject_dirs.remove(i); }
                rescan_inject(self);
                self.dirty = true;
            }
            Action::InjectNow => { sync_dialog_hook(self); self.dirty = true; }
            Action::ToggleDialogBarConfirm => {
                self.cfg.dialog_bar_confirm = !self.cfg.dialog_bar_confirm;
                self.dirty = true;
            }
            Action::SetHoverDelay(ms) => {
                self.cfg.hover_delay_ms = ms.clamp(200, 3000);
                self.dirty = true;
            }
            Action::SetRenameClickDelay(ms) => {
                self.cfg.rename_click_ms = clamp_rename_click_ms(ms);
                self.dirty = true;
            }
            Action::ToggleFastRecycle => {
                self.cfg.fast_recycle = !self.cfg.fast_recycle;
                crate::fast_recycle::set_enabled(self.cfg.fast_recycle);
                self.dirty = true;
            }
            Action::OpenRecovery => {
                #[cfg(feature = "plugins")]
                {
                    self.settings_section = crate::ui::SEC_PLUGINS;
                    self.plugin_subpage = 0;
                    self.plugin_detail = Some("zenfile.recovery".into());
                    self.apply_one(ctx, Action::OpenSettings);
                    ctx.request_repaint();
                }
                #[cfg(not(feature = "plugins"))]
                {
                    self.ops.push_msg("精简版不含「已删除文件恢复」插件".into(), true);
                }
            }
            Action::RecoveryScan { drive } => {
                if !crate::loader::recovery_available() {
                    self.recovery.notice = "恢复插件未安装或 DLL 版本过旧".into();
                    ctx.request_repaint();
                    return;
                }
                if self.recovery.scanning { return; }
                self.recovery.scanning = true;
                self.recovery.rows.clear();
                self.recovery.error.clear();
                self.recovery.notice = format!("正在只读扫描 {drive}: 的空闲 MFT 记录…");
                let (tx, rx) = std::sync::mpsc::channel();
                self.recovery_rx = Some(rx);
                let spawned = std::thread::Builder::new()
                    .name("zf-recovery-scan".into()).stack_size(256 * 1024)
                    .spawn(move || {
                        let json = crate::loader::recovery_scan(drive).unwrap_or_else(|| {
                            r#"{"rows":[],"scanned":0,"truncated":false,"error":"恢复插件没有返回数据"}"#.into()
                        });
                        let _ = tx.send((0u8, json));
                    });
                if spawned.is_err() {
                    self.recovery.scanning = false;
                    self.recovery_rx = None;
                    self.recovery.notice = "无法启动扫描线程".into();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            Action::RecoveryRestore { id, dest } => {
                if !crate::loader::recovery_available() {
                    self.recovery.notice = "恢复插件未安装或 DLL 版本过旧".into();
                    ctx.request_repaint();
                    return;
                }
                if self.recovery.scanning { return; }
                self.recovery.scanning = true;
                self.recovery.notice = "正在按数据运行表恢复文件…".into();
                let (tx, rx) = std::sync::mpsc::channel();
                self.recovery_rx = Some(rx);
                let spawned = std::thread::Builder::new()
                    .name("zf-recovery-restore".into()).stack_size(256 * 1024)
                    .spawn(move || {
                        let json = crate::loader::recovery_restore(&id, &dest).unwrap_or_else(|| {
                            r#"{"ok":false,"path":"","bytes":0,"error":"恢复插件没有返回数据"}"#.into()
                        });
                        let _ = tx.send((1u8, json));
                    });
                if spawned.is_err() {
                    self.recovery.scanning = false;
                    self.recovery_rx = None;
                    self.recovery.notice = "无法启动恢复线程".into();
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            // 设置 ·「曲线」页的三个动作：只改 `cfg.op_chart`，随后走和其它
            // 设置开关完全相同的 `dirty` 持久化路径（不再造第二套保存时机）。
            Action::ToggleOpChartSeries { series } => {
                self.dirty |= opchart_toggle(&mut self.cfg.op_chart, series);
                ctx.request_repaint();
            }
            Action::CycleOpChartColor { series } => {
                self.dirty |= opchart_cycle_color(&mut self.cfg.op_chart, series);
                // 换色是 0.18s 渐变，需要连续重绘把过渡画完。
                ctx.request_repaint();
            }
            Action::ResetOpChart => {
                self.dirty |= opchart_reset(&mut self.cfg.op_chart);
                ctx.request_repaint();
            }
            Action::ToggleRestoreUpScroll => {
                self.cfg.restore_up_scroll = !self.cfg.restore_up_scroll;
                self.flush_state();
            }
            Action::ToggleRestoreUpSelection => {
                self.cfg.restore_up_selection = !self.cfg.restore_up_selection;
                self.flush_state();
            }
            Action::SetMenuBackdrop(m) => {
                self.cfg.menu_backdrop = m.min(1);
                // 切到自研模式：立刻清掉系统 DWM 背板，下一帧起 clear_color 转为不透明。
                if self.cfg.menu_backdrop == 1 && self.hwnd != 0 {
                    let build = self.backdrop.caps().build;
                    let _ = crate::sysbackdrop::apply(
                        self.hwnd, crate::sysbackdrop::Kind::None, build, self.theme.dark);
                    self.sys_backdrop = None;
                    self.sys_backdrop_ok = false;
                }
                self.dirty = true;
            }
            Action::SetMenuWindow(m) => {
                self.cfg.menu_window = m.min(1);
                self.dirty = true;
            }
            Action::SetMenuMaxHeight(pct) => {
                self.cfg.menu_max_height = pct.clamp(35, 85);
                self.dirty = true;
            }
            Action::ToggleMenuItem(menu, key) => {
                self.menu_cfg.toggle(&menu, &key);
                self.dirty = true;
            }
            Action::MoveMenuItem(menu, key, delta) => {
                self.menu_cfg.nudge(&menu, &key, delta);
                self.dirty = true;
            }
            Action::MoveMenuItemTo(menu, key, to) => {
                self.menu_cfg.move_to(&menu, &key, to);
                self.dirty = true;
            }
            Action::ResetMenuItem(menu) => {
                self.menu_cfg.reset(&menu);
                self.dirty = true;
            }
            Action::SetMaxConcurrency(n) => {
                self.max_concurrency = n.clamp(1, 8);
                self.ops.set_concurrency(self.max_concurrency);
                // 并发路数变化会改变单 job 的线程上限，立即收紧已有策略。
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetCopyPolicy(policy) => {
                use zenfile_core::model::CopyPolicy;
                self.copy_policy = match policy {
                    CopyPolicy::Multi(_) => CopyPolicy::Multi(
                        self.copy_threads.min(crate::ops::effective_thread_limit(self.max_concurrency)) as u8),
                    p => p,
                };
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetCopyThreads(n) => {
                use zenfile_core::model::CopyPolicy;
                let limit = crate::ops::effective_thread_limit(self.max_concurrency);
                self.copy_threads = n.clamp(1, limit);
                self.copy_policy = CopyPolicy::Multi(self.copy_threads as u8);
                self.ops.set_policy(self.copy_policy);
                self.dirty = true;
            }
            Action::SetOperationPolicy { id, policy } => {
                if let Some(p) = self.ops.active().iter().find(|p| p.id == id) {
                    if let Ok(mut g) = p.policy.lock() { *g = policy; }
                    if let Ok(mut g) = p.auto_candidate.lock() { *g = None; }
                }
            }
            Action::RevealFolder(path) => {
                let p = path.clone();
                let _ = std::thread::Builder::new().name("zenfile-reveal".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { let _ = open::that(&p); });
            }
            Action::ToggleFavorite(path) => {
                // 同一个入口负责收藏与取消：点在已收藏项上就是移除。
                if let Some(i) = self.favorites.iter().position(|p| p == &path) {
                    self.favorites.remove(i);
                } else {
                    self.favorites.insert(0, path);
                    // 收藏区是导航窗格，不是文件柜；超出可见范围就没有意义。
                    self.favorites.truncate(FAVORITE_CAP);
                }
                self.dirty = true;
            }
            Action::JumpToShortcut(path) => {
                if let Some(dir) = crate::shortcut::reveal_folder(&path) {
                    self.apply_one(ctx, Action::Navigate { leaf: self.active_leaf, path: dir });
                }
            }
            Action::OpenInExplorer { path } => {
                let p = path.clone();
                let _ = std::thread::Builder::new().name("zenfile-explorer".into())
                    .stack_size(256 * 1024)
                    .spawn(move || { open_in_explorer(&p); });
            }
            Action::SetPluginSetting { plugin, key, value } => {
                if plugin == "zenfile.recovery" {
                    crate::loader::recovery_set(&key, &value);
                }
                if plugin == "zenfile.index" {
                }
                // 设置页「索引」分区的按钮需要弹系统选择器、或直接驱动 DLL 的
                // 扫描控制，这类活只能在宿主侧做。它们复用同一个动作通道，用
                // `__index/` 前缀与真正的设置项区分：带前缀的**不**写进插件
                // 设置、**不**下发给 DLL，也不参与持久化。
                if plugin == "zenfile.index" {
                    if let Some(op) = key.strip_prefix("__index/") {
                        self.index_command(op, &value);
                        self.flush_state();
                        ctx.request_repaint();
                        return;
                    }
                }
                // 索引设置必须即时下发给 DLL；结构性变更自动重建索引。
                if plugin == "zenfile.index" {
                    crate::loader::index_set(&key, &value);
                    let structural = matches!(key.as_str(),
                        "roots" | "max_depth" | "exclude_dirs" | "include_hidden"
                        | "index_dirs" | "max_entries"
                        // 设备类型开关会改变自动发现的盘符集合，必须重建；
                        // 否则 UI 显示已改但索引范围仍旧，属于「设置不生效」。
                        | "include_removable" | "include_optical" | "include_network");
                    // `enabled` 要看**新**值：`set_setting` 还没执行，`plugin_str`
                    // 拿到的是旧值，用它判断「刚被关掉」会反过来重建一次。
                    let on = if key == "enabled" {
                        value != "0"
                    } else {
                        self.plugin_str("zenfile.index", "enabled", "1") != "0"
                    };
                    if key == "enabled" {
                        // 启用/停用都算「门控刚被用户动过」：空闲起点从现在算，
                        // 重新启用后的第一次 tick 不会因为旧时间戳立刻全盘重建。
                        self.reset_index_idle();
                    }
                    if key == "enabled" && !on {
                        crate::loader::index_cancel();
                        self.index_mode = false;
                    } else if (structural || key == "enabled") && on {
                        // 用户亲手打开的开关 / 改的范围：这是**显式**操作，和
                        // 「立即重建」按钮同一类，不走三道门。
                        let _ = crate::loader::index_rebuild();
                        self.index_build_at = Instant::now();
                    }
                    self.refresh_index_status();
                }
                if let Some(id) = key.strip_prefix("__contrib/") {
                    self.plugin_registry.set_contribution(&plugin, id,
                        value == "1" || value == "true");
                } else {
                    PluginHost::set_setting(&mut self.plugin_registry, &plugin, &key, &value);
                    if plugin == "zenfile.archive" && key == "sevenzip_path" {
                        crate::loader::archive_set_sevenzip(&value);
                    }
                }
                // 插件设置 / 贡献开关必须即时落盘，不能被 1.5s 防抖吞掉。
                self.flush_state();
                ctx.request_repaint();
            }
            Action::OpenExtensions => {
                // mini 版没有插件分区，这个动作没有落点。
                #[cfg(feature = "plugins")]
                {
                    self.settings_section = crate::ui::SEC_PLUGINS;
                    self.apply_one(ctx, Action::OpenSettings);
                }
            }
            Action::OpenArchive { path } => {
                // 直接把压缩包作为只读虚拟目录打开，可逐层浏览内部条目。
                let leaf = self.active_leaf;
                self.apply_one(ctx, Action::Navigate { leaf, path: archive_root(&path) });
            }
            Action::ExtractArchive { src, dst } => {
                let del = self.plugin_registry
                    .setting("zenfile.archive", "delete_after_extract")
                    .map(|v| v == "1" || v == "true").unwrap_or(false);
                let opts = archive_options(&self.plugin_registry, del);
                let _ = std::fs::create_dir_all(&dst);
                match crate::loader::archive_extract(&src, &dst, &opts) {
                    Ok(n) => {
                        self.archive_status = Some((true,
                            format!("已解压 {n} 个条目到 {}", dst.display())));
                        self.apply_one(ctx, Action::Refresh { leaf: self.active_leaf });
                    }
                    Err(e) => self.archive_status = Some((false, e)),
                }
                self.dirty = true;
            }
            Action::CompressArchive { paths, dst, format } => {
                let del = self.plugin_registry
                    .setting("zenfile.archive", "delete_after_compress")
                    .map(|v| v == "1" || v == "true").unwrap_or(false);
                let opts = archive_options(&self.plugin_registry, del);
                match crate::loader::archive_compress(&paths, &dst, &format, &opts) {
                    Ok(n) => {
                        self.archive_status = Some((true,
                            format!("已压缩 {n} 个项目到 {}", dst.display())));
                        self.apply_one(ctx, Action::Refresh { leaf: self.active_leaf });
                    }
                    Err(e) => self.archive_status = Some((false, e)),
                }
                self.dirty = true;
            }
            Action::SetMenuMaterial(v) => {
                self.cfg.menu_material = Material::from_u8(v).as_u8();
                self.dirty = true;
            }
            Action::SetWindowMaterial(v) => {
                self.cfg.window_material = Material::from_u8(v).as_u8();
                self.dirty = true;
            }
            Action::SetBackground { path } => {
                self.background = path.filter(|q| q.is_file());
                self.dirty = true;
            }
            Action::PickBackground => {
                // 旧实现在这里同步 `pick_sync`（最长 600 s），会把主窗口和选择器
                // 一起冻死。现在只发起请求，结果由 `poll_ui_picks` 取回并设成背景。
                self.start_ui_pick(PickSlot::Background);
            }
            Action::SetBackgroundDim(v) => {
                self.cfg.background_dim = v.clamp(0.15, 0.9);
                self.dirty = true;
            }
            Action::MarqueeSelect { leaf, paths, add } => {
                if let Some(t) = self.tree.pane_mut(leaf).map(|p| p.tab_mut()) {
                    if !add { t.view.selection.clear(); }
                    for path in paths { t.view.selection.insert(path); }
                }
            }
            Action::MoveTo { paths, dest } => {
                let safe: Vec<PathBuf> = paths.into_iter()
                    .filter(|p| !is_virtual(&dest)
                        && p.parent() != Some(dest.as_path())
                        && !(p.is_dir() && dest.starts_with(p)))
                    .collect();
                if !safe.is_empty() {
                    self.ops.submit(OpKind::Move, safe, Some(dest));
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
            }
            Action::CopyTo { paths, dest } => {
                let safe: Vec<PathBuf> = paths.into_iter()
                    .filter(|p| !is_virtual(&dest)
                        && !(p.is_dir() && dest.starts_with(p)))
                    .collect();
                if !safe.is_empty() {
                    self.ops.submit(OpKind::Copy, safe, Some(dest));
                    self.need_refresh = true;
                    self.need_refresh_seen = false;
                    self.need_refresh_frames = 0;
                }
            }
            Action::OpenCloudLogin { provider } => {
                if crate::cloud::ui::is_known_provider(&provider) {
                    self.cloud_ui.open_provider(&provider);
                    self.menu = None;
                    self.submenu = None;
                    self.submenu_pinned = false;
                    ctx.request_repaint();
                }
            }
            Action::CloudLoginSubmit => {
                self.cloud_ui.submit(Arc::clone(&self.cloud));
                ctx.request_repaint();
            }
            Action::CloseCloudLogin => {
                self.cloud_ui.close();
                ctx.request_repaint();
            }
            Action::OpenCloudBrowser { provider } => {
                if let Some(url) = crate::cloud::ui::browser_login_url(&provider) {
                    let _ = std::thread::Builder::new()
                        .name("zenfile-cloud-browser".into())
                        .stack_size(256 * 1024)
                        .spawn(move || {
                            if open::that(url).is_err() {
                                crate::notify::push("无法打开浏览器，请手动访问云盘官网".into(), true);
                            }
                        });
                }
            }
            Action::CloudLogout { provider } => {
                match request_cloud_logout(
                    &mut self.cloud_ui,
                    self.cloud_store_job.as_ref(),
                    &self.cloud_logout_jobs,
                    &provider,
                ) {
                    CloudLogoutGate::Open => ctx.request_repaint(),
                    CloudLogoutGate::SavePending => {
                        crate::notify::push("云盘账号正在保存，请稍后再退出".into(), true);
                        ctx.request_repaint();
                    }
                    CloudLogoutGate::Unavailable => {}
                }
            }
            Action::CloudLogoutConfirm { provider } => {
                if !begin_confirmed_cloud_logout(
                    Arc::clone(&self.cloud),
                    &mut self.cloud_ui,
                    self.cloud_store_job.as_ref(),
                    &mut self.cloud_logout_jobs,
                    provider.clone(),
                ) {
                    return;
                }
                if self.cloud_ui.dialog.as_ref().map(|d| d.provider.as_str()) == Some(provider.as_str()) {
                    self.cloud_ui.close();
                }
                self.clear_provider_cloud_state(&provider);
                self.cloud_accounts.insert(
                    provider.clone(),
                    crate::cloud::ui::CloudAccountState::Loading,
                );
                self.apply_one(
                    ctx,
                    Action::Navigate {
                        leaf: self.active_leaf,
                        path: cloud_root(),
                    },
                );
                self.dirty = true;
            }
            Action::CloudLogoutCancel => {
                self.cloud_ui.cancel_logout();
                ctx.request_repaint();
            }
            Action::OpenSettings => {
                // 「打开设置」可能从隐藏态发起：先把窗口取回来，否则页面
                // 切好了用户也看不到任何东西。
                if self.suspended {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    let _ = tray::activate_hwnd(self.hwnd);
                    self.suspended = false;
                    self.last_activity = Instant::now();
                }
                let leaf = self.active_leaf;
                let settings = settings_path();
                let existing = self.tree.pane(leaf)
                    .and_then(|p| p.tabs.iter().position(|t| is_settings(&t.path)));
                if let Some(idx) = existing {
                    if let Some(pane) = self.tree.pane_mut(leaf) { pane.active = idx; }
                } else {
                    let id = self.next_id();
                    let tab = Tab::new(id, settings.clone());
                    if let Some(pane) = self.tree.pane_mut(leaf) {
                        pane.tabs.push(tab);
                        pane.active = pane.tabs.len() - 1;
                        let idx = pane.active;
                        self.start_load(leaf, idx);
                    }
                }
                self.active_leaf = leaf;
                self.address = display_path(&settings);
                self.address_editing = false;
                self.search.clear();
                self.menu = None;
                self.submenu = None;
        self.submenu_pinned = false;
                self.dirty = true;
            }
            Action::TogglePreview => {
                self.cfg.layout.toggle_kind(LayoutKind::PreviewPane, LayoutDock::Right);
                self.dirty = true;
            }
            Action::ToggleHidden => { if let Some(t) = self.active_tab_mut() { t.show_hidden = !t.show_hidden; } self.refresh_all(); }
            Action::ToggleProtected => { if let Some(t) = self.active_tab_mut() { t.show_system = !t.show_system; } self.refresh_all(); }
            Action::SetAccentWidths { nav, preview } => {
                if let Some(n) = nav { self.cfg.layout.nav_width = n; }
                if let Some(p) = preview { self.cfg.layout.preview_width = p; }
                self.cfg.layout = self.cfg.layout.clamped();
                self.dirty = true;
            }
            Action::SetLayout(l) => {
                if self.cfg.layout != l {
                    self.cfg.layout = l.clamped();
                    self.dirty = true;
                }
            }
            Action::ResetLayout => {
                self.cfg.layout = LayoutConfig::default();
                self.press.layout_drag = None;
                self.press.layout_editor = None;
                self.press.layout_selected = None;
                self.dirty = true;
            }
            Action::ToggleLayoutSnap => {
                self.cfg.layout.snap = !self.cfg.layout.snap;
                self.dirty = true;
            }
            Action::SetSearchOptions(opt) => {
                if let Some(t) = self.active_tab_mut() {
                    t.view.search = opt;
                    t.view.dirty = true;
                }
                self.reindex_dirty();
                self.dirty = true;
                let leaf = self.active_leaf;
                self.spawn_recursive(leaf);
            }
            Action::ToggleSearchPanel => {
                self.search_panel = !self.search_panel;
                self.menu = None;
                self.submenu = None;
        self.submenu_pinned = false;
            }
            Action::ToggleAutostart => {
                let want = !self.cfg.autostart;
                let ok = std::env::current_exe()
                    .map(|exe| crate::tray::set_autostart(want, &exe))
                    .unwrap_or(false);
                if ok { self.cfg.autostart = want; self.dirty = true; }
            }
            Action::ToggleSilentStart => {
                self.cfg.silent_start = !self.cfg.silent_start;
                self.dirty = true;
            }
            Action::RequestClose => {
                // 标准后台常驻：关闭只是把窗口藏起来，进程与状态都留着，
                // 再次启动 exe 由新进程通过单实例把这一份唤起。
                self.hide_window(ctx);
            }
            Action::ShowWindow => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                self.suspended = false;
                self.last_activity = Instant::now();
            }
            Action::HideWindow => { self.hide_window(ctx); }
            Action::ForceQuit => {
                self.begin_exit(ctx);
            }
            Action::SetStartupMode(m) => {
                self.startup_mode = m.min(2);
                self.dirty = true;
            }
            Action::DismissRestore => { self.ask_restore = None; }
            Action::ShowProperties { path } => {
                // Re-opening an already-open target just brings it to the
                // front; a brand-new target gets its own state + viewport.
                if !self.properties.contains_key(&path) {
                    // Stop a previous read loop so a huge-file hash never runs
                    // with no consumer.
                    if let Some(old) = self.properties.get(&path) {
                        if let Some(job) = &old.hash { job.cancel.store(true, Ordering::Relaxed); }
                    }
                    let (readonly, hidden, _) = file_attributes(&path);
                    let result = Arc::new(Mutex::new(None));
                    spawn_stat(path.clone(), result.clone());
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(path.clone(), holders.clone());
                    // Computed once: the OS window stays draggable afterwards.
                    let pos = child_viewport_pos(ctx, theme::PROP_W, theme::PROP_H, 0.0, 0.0);
                    let is_dir = path.is_dir();
                    let is_drive = zenfile_core::model::is_drive_root(&path);
                    // 只在**打开**驱动器属性页时触发一次后台采集（幂等）：
                    // 这里不是绘制路径，不会每帧打一次。属性页的「常规」tab 与
                    // 状态栏都只读 diskinfo::cached()，缓存未命中时显示占位文案。
                    if is_drive { crate::diskinfo::request(&path); }
                    // Prefill a cached digest when one exists and still matches.
                    let mut hash_preset: Option<HashView> = None;
                    let mut hash_stale = false;
                    if !is_dir {
                        if let Some((size, mtime)) = hash_size_mtime(&path) {
                            if let Ok(g) = self.hash_cache.lock() {
                                if let Some(e) = g.get(&path) {
                                    if e.size == size && e.mtime == mtime
                                        && e.sha256.len() == 64 {
                                        hash_preset = Some(HashView::Done {
                                            md5: e.md5.clone(), sha1: e.sha1.clone(),
                                            sha256: e.sha256.clone() });
                                    } else {
                                        hash_stale = true;
                                    }
                                }
                            }
                        }
                    }
                    self.property_gen = self.property_gen.wrapping_add(1);
                    self.property_instance = self.property_instance.wrapping_add(1);
                    let instance_id = self.property_instance;
                    self.properties.insert(path.clone(), PropertiesState {
                        path: path.clone(), instance_id, is_dir, result, holders,
                        readonly, hidden,
                        draft: (readonly, hidden), tab: 0, pos, status: None,
                        page_gen: self.property_gen,
                        compact_open: false, compact_gen: 0, compact_fmt: 0, compact_auto: false,
                        compact_efficient: true, compact_skip_on: true,
                        compact_skip: "jpg, png, mp4, mp3, zip, 7z, pdf".into(),
                        hash: None, is_drive, hash_preset, hash_stale,
                    });
                    self.menu = None;
                    self.compact_stop.store(true, Ordering::SeqCst);
                }
                self.properties_active = path.clone();
            }
            Action::CloseProperties => {
                let path = self.properties_active.clone();
                self.compact_stop.store(true, Ordering::SeqCst);
                if let Some(st) = self.properties.get(&path) {
                    if let Some(job) = &st.hash { job.cancel.store(true, Ordering::Relaxed); }
                }
                self.properties.remove(&path);
                if self.verify.as_ref().map(|v| v.path == path).unwrap_or(false) {
                    self.verify = None;
                }
                if self.picker.as_ref().map(|v| v.owner == path).unwrap_or(false) {
                    self.picker = None;
                }
                if self.properties_active == path {
                    self.properties_active = PathBuf::new();
                }
            }
            Action::FocusProperty { path } => {
                // Re-opened windows keep their existing state; just focus them.
                if self.properties.contains_key(&path) {
                    self.properties_active = path;
                }
            }
            Action::OpenHashVerify { path } => {
                // From the context menu there may be no Properties window yet;
                // create it first (it also seeds the cached digests).
                if !self.properties.contains_key(&path) {
                    self.apply_one(ctx, Action::ShowProperties { path: path.clone() });
                }
                // Verification must be one-click: start hashing immediately
                // if this file has no fresh digests yet, then open the popup.
                self.properties_active = path.clone();
                let (is_dir, need) = self.properties.get(&path).map(|st| {
                    let hv = st.hash.as_ref().map(|j| j.snapshot())
                        .unwrap_or_else(|| st.hash_preset.clone()
                            .unwrap_or(HashView::Idle));
                    (st.is_dir, !matches!(hv, HashView::Done { .. }))
                }).unwrap_or((true, true));
                if !is_dir && need { start_hashes(self); }
                if self.verify.as_ref().map(|v| v.path != path).unwrap_or(true) {
                    self.verify = Some(VerifyState::new(path));
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseHashVerify => {
                self.verify = None;
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::PickVerifyFile => {
                // No OS common dialog: open ZenFile's own file browser.
                let Some(v) = self.verify.as_ref() else { return; };
                let start = v.path.parent().map(|p| p.to_path_buf())
                    .unwrap_or_default();
                self.picker = Some(FilePickerState::new(v.path.clone(), start));
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseFilePicker => {
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerNavigate { path } => {
                if path.is_file() {
                    self.apply_one(ctx, Action::FilePickerConfirm { path });
                    return;
                }
                if !path.as_os_str().is_empty() && !path.is_dir() { return; }
                if let Some(p) = self.picker.as_mut() {
                    p.cwd = path;
                    p.refresh();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerUp => {
                if let Some(p) = self.picker.as_mut() {
                    if !p.at_root() {
                        p.cwd = p.cwd.parent().map(|x| x.to_path_buf())
                            .unwrap_or_default();
                        p.refresh();
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerSelect { path } => {
                if let Some(p) = self.picker.as_mut() { p.selected = Some(path); }
                self.dirty = true;
            }
            Action::FilePickerToggleFilter => {
                if let Some(p) = self.picker.as_mut() {
                    p.show_all = !p.show_all;
                    p.refresh();
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerRefresh => {
                if let Some(p) = self.picker.as_mut() { p.refresh(); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::FilePickerConfirm { path } => {
                if !path.is_file() {
                    self.apply_one(ctx, Action::FilePickerNavigate { path });
                    return;
                }
                let Some(v) = self.verify.as_mut() else { return; };
                let target = v.path.file_name()
                    .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let label = path.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let take = bytes.len().min(256 * 1024);
                        let text = String::from_utf8_lossy(&bytes[..take]);
                        let mut e = crate::hash::parse_expected(&text, &target);
                        if e.is_empty() {
                            v.expected = crate::hash::Expected::default();
                            v.note = Some(format!(
                                "{label} 中没有找到可用的 MD5 / SHA-1 / SHA-256 校验值"));
                        } else {
                            e.source = format!("校验文件：{label}");
                            v.expected = e;
                            v.note = None;
                        }
                    }
                    Err(e) => {
                        v.expected = crate::hash::Expected::default();
                        v.note = Some(format!("无法读取校验文件：{e}"));
                    }
                }
                v.gen = v.gen.wrapping_add(1);
                self.picker = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::HashVerifyManual { value } => {
                let Some(v) = self.verify.as_mut() else { return; };
                v.manual = value.clone();
                let mut e = crate::hash::Expected::default();
                if let Some((n, h)) = crate::hash::normalize_hash(&value) {
                    match n {
                        32 => e.md5 = Some(h),
                        40 => e.sha1 = Some(h),
                        _ => e.sha256 = Some(h),
                    }
                } else {
                    e = crate::hash::parse_expected(&value, "");
                }
                if e.is_empty() {
                    v.expected = crate::hash::Expected::default();
                    v.note = Some("请输入 32 / 40 / 64 位十六进制校验值，或选择校验清单文件".into());
                } else {
                    e.source = "手动输入 / 剪贴板".into();
                    v.expected = e;
                    v.note = None;
                }
                v.gen = v.gen.wrapping_add(1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::HashVerifyPaste => {
                let text = arboard::Clipboard::new().ok()
                    .and_then(|mut c| c.get_text().ok());
                if let Some(t) = text {
                    self.apply_one(ctx, Action::HashVerifyManual { value: t });
                }
            }
            Action::ComputeFileHashes => { start_hashes(self); }
            Action::CancelFileHashes => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    if let Some(job) = st.hash.take() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
            Action::SetPropertiesTab(tab) => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.tab = tab.min(3);
                    st.compact_open = false;
                }
            }
            Action::OpenCompactPanel => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.compact_open = true;
                    st.compact_gen = st.compact_gen.wrapping_add(1);
                    compact_rescan(self);
                }
            }
            Action::CloseCompactPanel => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) { st.compact_open = false; }
                self.compact_stop.store(true, Ordering::SeqCst);
            }
            Action::SetCompactOption { fmt, auto, efficient, skip_on, skip } => {
                let mut rescan = false;
                let mut auto_off = false;
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    if let Some(v) = fmt { st.compact_fmt = v.min(3); }
                    if let Some(v) = auto {
                        if st.compact_auto && !v { auto_off = true; }
                        st.compact_auto = v;
                    }
                    if let Some(v) = efficient { st.compact_efficient = v; rescan = true; }
                    if let Some(v) = skip_on { st.compact_skip_on = v; rescan = true; }
                    if let Some(v) = skip { st.compact_skip = v; rescan = true; }
                }
                if auto_off { self.compact_stop.store(true, Ordering::SeqCst); }
                if rescan { compact_rescan(self); }
            }
            Action::CompactRescan => { compact_rescan(self); }
            Action::CompactStart => {
                let Some(st) = self.properties.get(&self.properties_active) else { return; };
                let path = st.path.clone();
                // Remember which folder the worker is acting on so a finished
                // job re-stats exactly this target and refreshes its on-disk
                // size (compression is otherwise invisible in 磁盘占用).
                self.compact_path = path.clone();
                self.compact_finished = false;
                let skips = if st.compact_skip_on { crate::compact::parse_skips(&st.compact_skip) }
                            else { Vec::new() };
                let fmt = crate::compact::Format::from_u8(st.compact_fmt);
                crate::compact::start_compress_with_scan(
                    path, skips, st.compact_efficient, fmt, st.compact_auto,
                    self.compact_scan.clone(), self.compact_progress.clone(),
                    self.compact_stop.clone());
                self.compact_finished = false;
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    st.status = Some(("已开始压缩，可在下方查看进度".to_owned(), false));
                }
            }
            Action::CompactDecompress => {
                let Some(st) = self.properties.get(&self.properties_active) else { return; };
                let snap = self.compact_scan.lock().ok().and_then(|g| g.clone());
                let Some(snap) = snap else { return; };
                let skips = if st.compact_skip_on { crate::compact::parse_skips(&st.compact_skip) }
                            else { Vec::new() };
                crate::compact::start_decompress(
                    st.path.clone(), snap, skips, st.compact_efficient,
                    self.compact_scan.clone(), self.compact_progress.clone(),
                    self.compact_stop.clone());
            }
            Action::CompactStop => {
                self.compact_stop.store(true, Ordering::SeqCst);
                if let Ok(mut g) = self.compact_progress.lock() {
                    g.running = false;
                    g.monitoring = false;
                }
            }
            Action::RefreshProperties => {
                let had_hash = self.properties.get(&self.properties_active)
                    .map(|s| s.hash.is_some()).unwrap_or(false);
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let result = Arc::new(Mutex::new(None));
                    spawn_stat(st.path.clone(), result.clone());
                    st.result = result;
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
                // The bytes may have changed; a stale digest would be worse
                // than no digest. Only re-run when the user already asked for
                // one, so 刷新 never silently starts hashing a huge file.
                if had_hash { start_hashes(self); }
            }
            Action::RefreshFileHolders => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
            }
            Action::TerminateHolder { pid } => {
                let res = crate::filelock::terminate_holder(pid);
                set_prop_status(self, res);
                // 占用者变了：作废右键菜单的探测缓存，下一次右键重新查。
                if !self.properties_active.as_os_str().is_empty() {
                    crate::lockprobe::invalidate(&self.properties_active);
                }
                // Always re-scan: a failed termination must not leave a
                // stale "terminated" row, and a successful one must remove it.
                if let Some(st) = self.properties.get_mut(&self.properties_active) {
                    let holders = Arc::new(Mutex::new(None));
                    spawn_holders(st.path.clone(), holders.clone());
                    st.holders = holders;
                }
            }
            Action::EndProcess { pid } => {
                let res = crate::procman::end_process(pid);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::RefreshProcesses => {
                crate::procman::refresh(true);
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::RefreshTaskManager => {
                crate::procman::refresh(true);
                crate::sysmon::refresh(true);
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            Action::ControlService { name, start } => {
                let res = crate::sysservices::control_service(&name, start);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Action::SetStartup { key, scope, enabled } => {
                let found = crate::sysservices::snapshot().and_then(|s| {
                    s.startup.into_iter().find(|x| x.key == key && x.scope == scope)
                });
                let res = match found {
                    Some(item) => crate::sysservices::set_startup(&item, enabled),
                    None => Err("启动项已变化，请刷新后重试".into()),
                };
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
                crate::sysconnections::refresh(true);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Action::RestartService { name } => {
                let res = crate::sysservices::restart_service(&name);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
            }
            Action::SetServiceStartType { name, start_type } => {
                let res = crate::sysservices::set_service_start_type(&name, &start_type);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysservices::refresh(true);
            }
            Action::SetProcessPriority { pid, priority } => {
                let res = crate::procman::set_priority(pid, &priority);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::SetProcessEfficiency { pid, enabled } => {
                let res = crate::procman::set_efficiency(pid, enabled);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::SetProcessSuspended { pid, suspended } => {
                let res = crate::procman::set_suspended(pid, suspended);
                match res {
                    Ok(msg) => self.ops.push_msg(msg, false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::procman::refresh(true);
            }
            Action::CloseConnection {
                protocol, local_addr, local_port, remote_addr, remote_port, state, pid,
            } => {
                let res = crate::sysconnections::close_tcp(&crate::sysconnections::ConnectionInfo {
                    protocol, local_addr, local_port, remote_addr, remote_port, state, pid,
                });
                match res {
                    Ok(()) => self.ops.push_msg("连接已断开".into(), false),
                    Err(msg) => self.ops.push_msg(msg, true),
                }
                crate::sysconnections::refresh(true);
            }
            Action::SetPropertyDraft { readonly, hidden } => {
                if let Some(st) = self.properties.get_mut(&self.properties_active) { st.draft = (readonly, hidden); }
            }
            Action::SetFileAttributes { path, readonly, hidden } => {
                match write_file_attributes(&path, readonly, hidden) {
                    Ok(()) => {
                        if let Some(st) = self.properties.get_mut(&self.properties_active) {
                            if st.path == path {
                                st.readonly = readonly;
                                st.hidden = hidden;
                                st.draft = (readonly, hidden);
                                if let Ok(mut g) = st.result.lock() {
                                    if let Some(v) = g.as_mut() {
                                        v.readonly = readonly;
                                        v.hidden = hidden;
                                    }
                                }
                            }
                        }
                        self.refresh_all();
                    }
                    Err(e) => self.ops.push_msg(e, true),
                }
            }
            Action::CommitProperties { path, readonly, hidden, write_attributes, icon, close } => {
                let mut errors = Vec::new();
                let changed_icon = icon.is_some();
                if write_attributes {
                    if let Err(e) = write_file_attributes(&path, readonly, hidden) {
                        errors.push(e);
                    }
                }
                if let Some((file, index)) = icon {
                    if let Err(e) = crate::foldericon::apply(&path, &file, index) {
                        errors.push(e);
                    }
                }
                if errors.is_empty() {
                    self.dirty = true;
                    self.refresh_all();
                    if changed_icon { self.clear_icon_caches(&path); }
                    if close {
                        self.properties.remove(&self.properties_active);
                        self.properties_active = PathBuf::new();
                    } else {
                        self.apply_one(ctx, Action::RefreshProperties);
                    }
                } else {
                    set_prop_status(self, Err(errors.join("；")));
                }
            }
            Action::ApplyFolderIcon { path, file, index } => {
                let res = crate::foldericon::apply(&path, &file, index)
                    .map(|_| "文件夹图标已更新，资源管理器已同步刷新".to_string());
                // A stale cached thumbnail would keep showing the OLD folder
                // artwork in ZenFile even after Explorer picked up the change.
                // Clear the target, every cached ancestor (fan previews) and
                // any other thumbnail that may embed it, so the new icon is
                // visible on the very next frame instead of after the 1.5 s
                // fast-path window.
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self, res);
            }
            Action::ResetFolderIcon { path } => {
                let res = crate::foldericon::reset(&path)
                    .map(|_| "已还原默认文件夹图标，资源管理器已同步刷新".to_string());
                // Clear the target, every cached ancestor (fan previews) and
                // any other thumbnail that may embed it, so the new icon is
                // visible on the very next frame instead of after the 1.5 s
                // fast-path window.
                self.clear_icon_caches(&path);
                self.apply_one(ctx, Action::RefreshProperties);
                set_prop_status(self, res);
            }
            Action::SetAccessRight { path, principal, right, allow } => {
                let r = crate::sysinfo::grant_right(&path, &principal, &right, allow);
                let ok = r.ok;
                set_prop_status(self,
                                if ok { Ok(r.message) } else { Err(r.message) });
                // ACL-only refresh: no blank frame, no re-hash, no page flip.
                if ok { refresh_acl_only(self, &path, Some((&principal, &right, allow))); }
            }
            Action::RemoveAccessPrincipal { path, principal } => {
                let r = crate::sysinfo::remove_principal(&path, &principal);
                let ok = r.ok;
                set_prop_status(self,
                                if ok { Ok(r.message) } else { Err(r.message) });
                if ok { refresh_acl_only(self, &path, None); }
            }
            Action::FormatDrive { path, fs, unit, quick, label, confirm } => {
                if !confirm {
                    // The UI performs the two-step confirm; this is a guard.
                    set_prop_status(self, Err("请再次点击以确认格式化".into()));
                    if let Some(st) = self.format_dialog.as_mut() {
                        st.status = Some((false, "请再次点击以确认格式化".into()));
                    }
                } else if let Some(st) = self.format_dialog.as_mut() {
                    if st.job.is_some() {
                        st.status = Some((false, "格式化正在进行中".into()));
                    } else {
                        // format.com is blocking. Run it off the draw loop and
                        // publish the outcome into this window's own slot so a
                        // stale result can never land in a newer wizard.
                        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                        st.job = Some(slot.clone());
                        st.status = Some((true, "正在格式化，请勿拔出设备…".into()));
                        st.confirming = false;
                        let (p, f, u, q, l) =
                            (path.clone(), fs.clone(), unit.clone(), quick, label.clone());
                        let _ = std::thread::Builder::new()
                            .name("zenfile-format".into()).spawn(move || {
                                let r = crate::sysinfo::format_drive(&p, &f, &u, q, &l);
                                crate::devices::invalidate_drive_cache();
                                if let Ok(mut g) = slot.lock() {
                                    *g = Some((r.ok, r.message));
                                }
                            });
                    }
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                self.dirty = true;
            }
            Action::OpenFormat { path } => {
                let class = crate::devices::classify(&path);
                let fs = crate::devices::default_fs(class);
                if fs.is_empty() {
                    self.shell_feedback = Some((false,
                        crate::devices::unsupported_reason(class).to_owned()));
                } else {
                    // 每类设备一套默认参数：内置盘 NTFS/系统默认簇/快速，
                    // 移动盘 exFAT/64 KB，U 盘 exFAT/32 KB/完整，读卡器
                    // FAT32/4 KB/完整。切换文件系统时同样按档案回落。
                    let unit = crate::devices::default_format_unit(class, &fs);
                    let quick = crate::devices::quick_format_default(class);
                    self.property_instance = self.property_instance.wrapping_add(1);
                    self.format_dialog = Some(FormatState {
                        path: path.clone(), instance_id: self.property_instance,
                        fs, unit, quick, label: String::new(),
                        confirming: false,
                        pos: child_viewport_pos(ctx, theme::FORMAT_W, theme::FORMAT_H, 24.0, 24.0),
                        job: None, status: None,
                    });
                    self.menu = None;
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::CloseFormat => {
                self.format_dialog = None;
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SetFormatOption { key, value } => {
                if let Some(st) = self.format_dialog.as_mut() {
                    match key.as_str() {
                        "fs" => {
                            let class = crate::devices::classify(&st.path);
                            st.fs = value;
                            if !crate::devices::valid_format_unit(class, &st.fs, &st.unit) {
                                st.unit = crate::devices::default_format_unit(class, &st.fs);
                            }
                            st.confirming = false;
                        }
                        "unit" => {
                            let class = crate::devices::classify(&st.path);
                            if crate::devices::valid_format_unit(class, &st.fs, &value) {
                                st.unit = value;
                            }
                            st.confirming = false;
                        }
                        "quick" => { st.quick = value == "1"; }
                        "label" => { st.label = value; }
                        "confirm" => { st.confirming = value == "1"; }
                        "reset" => {
                            st.confirming = false;
                            st.status = None;
                        }
                        _ => {}
                    }
                }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::OpenSpaceAnalysis { path } => {
                // 同一目标已经开着窗口就不再重扫；否则优先复用缓存结果，
                // 避免「每次进这页面都会重新扫描」。
                if self.space_windows.contains_key(&path) {
                    self.menu = None;
                    return;
                }
                let hit = self.space_cache.get(&path)
                    .filter(|e| e.at.elapsed() < SPACE_CACHE_TTL)
                    .map(|e| (e.root.clone(), e.progress.clone()));
                let (scan, cached) = match hit {
                    Some((root, progress)) =>
                        (crate::space::ScanHandle::completed(root, progress), true),
                    None => (crate::space::spawn_scan(path.clone()), false),
                };
                if !cached { self.space_cache.remove(&path); }
                self.space_gen = self.space_gen.wrapping_add(1);
                self.space_instance = self.space_instance.wrapping_add(1);
                self.space_windows.insert(path.clone(), SpaceState {
                    path: path.clone(), instance_id: self.space_instance,
                    focus: path.clone(),
                    scan,
                    pos: child_viewport_pos(ctx, theme::SPACE_W, theme::SPACE_H, 0.0, 0.0),
                    gen: self.space_gen,
                    cached,
                    focus_history: vec![path.clone()],
                    focus_pos: 0,
                });
                self.menu = None;
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            Action::CloseSpaceAnalysis { path } => {
                if let Some(st) = self.space_windows.remove(&path) { st.scan.cancel(); }
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceRescan { path } => {
                // 手动重扫作废旧缓存，新结果完成后由 poll_space_cache 写回。
                if let Some(st) = self.space_windows.get_mut(&path) {
                    st.scan.cancel();
                    st.focus = path.clone();
                    st.focus_history = vec![path.clone()];
                    st.focus_pos = 0;
                    st.cached = false;
                    st.scan = crate::space::spawn_scan(path.clone());
                    self.space_gen = self.space_gen.wrapping_add(1);
                    st.gen = self.space_gen;
                }
                self.space_cache.remove(&path);
                self.dirty = true;
                ctx.request_repaint_after(Duration::from_millis(80));
            }
            Action::SpaceFocus { path, focus } => {
                self.space_set_focus(&path, focus, true);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceBack { path } => {
                self.space_step_focus(&path, -1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceForward { path } => {
                self.space_step_focus(&path, 1);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceHome { path } => {
                self.space_set_focus(&path, path.clone(), true);
                self.dirty = true;
                ctx.request_repaint();
            }
            Action::SpaceReveal { path } => {
                let target = if path.is_dir() { path.clone() }
                             else { path.parent().map(|p| p.to_path_buf()).unwrap_or(path) };
                self.apply_one(ctx, Action::RevealFolder(target));
            }
            Action::OpenDiskCleanup { path } => {
                let r = crate::sysinfo::disk_cleanup(&path);
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
            }
            Action::CreateShare { path, name, remark, all_access, max_uses } => {
                // The stat now lives behind the shared `result` slot (filled by the
                // background thread); a poisoned or not-yet-ready slot keeps the old
                // "no share yet" behaviour instead of creating a duplicate share.
                let existing = self.properties.get(&self.properties_active)
                    .and_then(|st| st.result.lock().ok().and_then(|g| g.clone()))
                    .and_then(|s| s.own_share.clone());
                let r = if existing.is_some() {
                    crate::sysinfo::update_share(&path, &name, &remark, all_access, max_uses)
                } else {
                    crate::sysinfo::create_share(&path, &name, &remark, all_access, max_uses)
                };
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
                self.apply_one(ctx, Action::RefreshProperties);
            }
            Action::DeleteShare { path, name } => {
                let r = if crate::sysinfo::share_owned_by(&path, &name) {
                    crate::sysinfo::delete_share(&name)
                } else {
                    crate::sysinfo::OpResult {
                        ok: false,
                        message: "该共享不属于当前文件夹，已阻止删除".into(),
                    }
                };
                set_prop_status(self,
                                if r.ok { Ok(r.message) } else { Err(r.message) });
                self.apply_one(ctx, Action::RefreshProperties);
            }
            Action::ToggleOperations => {
                self.operations_open = !self.operations_open;
                if self.operations_open {
                    // 从状态栏重新打开时，把此前手动隐藏的窗口全部恢复。
                    self.hidden_op_windows.clear();
                    self.operations_pos = child_viewport_pos(
                        ctx, theme::OP_W, theme::OP_H_BAR, 56.0, 44.0);
                }
            }
            Action::CancelOperation { id } => { self.ops.cancel(id); }
            Action::PauseOperation { id, paused } => { self.ops.set_paused(id, paused); }
            Action::RestoreSession => {
                if let Some(paths) = self.ask_restore.take() {
                    for path in paths {
                        self.apply_one(ctx, Action::NewTab { leaf: self.active_leaf, path: Some(path) });
                    }
                    self.dirty = true;
                }
            }
            Action::FocusAddress => {
                self.address = self.active_tab().map(|t| display_path(&t.path))
                    .unwrap_or_else(|| "此电脑".into());
                self.address_editing = true;
                self.focus_address = true;
                self.press.addr_select = 3;
            }
            Action::FocusSearch => { self.focus_search = true; }
            Action::CopyPath { leaf } => {
                let text = self.press.context_path.clone()
                    .or_else(|| {
                        self.tree.pane(leaf)
                            .and_then(|p| p.tab().view.selected_entries().first().map(|e| e.path.clone()))
                    })
                    .or_else(|| self.tree.pane(leaf).map(|p| p.tab().path.clone()))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !text.is_empty() {
                    ctx.copy_text(text.clone());
                    self.press.copied_flash =
                        Some((format!("已复制路径：{text}"), Instant::now()));
                }
            }
            Action::CaptureShortcut(v) => {
                self.shortcut_capture = v;
                if v.is_some() { self.shortcut_error.clear(); }
                self.dirty = true;
            }
            Action::RunCmd { cmd } => {
                if let Some(c) = Cmd::from_index(cmd) {
                    let leaf = self.active_leaf;
                    let index = self.tree.pane(leaf).map(|p| p.active).unwrap_or(0);
                    self.apply_one(ctx, cmd_action(c, leaf, index));
                }
            }
            Action::AssignShortcut { index, chord } => {
                let Some(cmd) = Cmd::from_index(index) else { return; };
                let binding = if chord.is_empty() { None } else { Binding::parse(&chord) };
                match self.shortcuts.set(cmd, binding) {
                    Ok(()) => { self.shortcut_error.clear(); }
                    Err(e) => { self.shortcut_error = e; }
                }
                self.shortcut_capture = None;
                self.dirty = true;
            }
            Action::ResetShortcuts => {
                self.shortcuts.reset();
                self.shortcut_capture = None;
                self.shortcut_error.clear();
                self.dirty = true;
            }
            // "退出" is an explicit quit, not a window close: it must bypass
            // the close-to-tray preference.
            Action::Quit => { self.apply_one(ctx, Action::ForceQuit); }
        }
    }

    /// 立即把偏好写盘，绕过 1.5s 防抖。设置类改动必须即时持久化：
    /// 用户改完立刻关闭 / 重启时，防抖未触发会表现为「又自己变回去了」。
    fn flush_state(&mut self) {
        self.dirty = true;
        self.last_save = Instant::now() - Duration::from_secs(10);
        self.state_retry_at = None;
        self.maybe_save();
    }

    /// Build the complete in-memory persistence snapshot. This method performs
    /// no serde serialization, disk I/O or merge; the state writer owns those
    /// operations so the UI thread never pays for them on the exit path.
    fn persisted_snapshot(&self) -> Option<Persisted> {
        let (mode, sort, desc) = self.active_tab()
            .map(|t| (format!("{:?}", t.view_mode), format!("{:?}", t.view.sort), t.view.desc))
            .unwrap_or_default();
        let mut paths = Vec::new();
        for_each_tab(&self.tree, &mut |t| {
            if persistable_path(&t.path) {
                paths.push(t.path.to_string_lossy().into_owned());
            }
        });
        Some(Persisted {
            dark: self.theme.dark,
            show_nav: self.cfg.layout.show_nav,
            show_preview: self.cfg.layout.show_preview,
            view_mode: mode,
            sort,
            desc,
            zoom: self.cfg.zoom,
            zoom_migrated: true,
            close_tray_migrated: true,
            show_system: self.show_system,
            shell_mask: self.shell_mask,
            shell_assoc: self.shell_assoc,
            shell_icons: self.shell_icons,
            maximized: self.maximized,
            pc_expanded: self.cfg.pc_expanded,
            fav_expanded: self.cfg.fav_expanded,
            paths,
            shortcuts: self.shortcuts.to_pairs(),
            new_menu: Some(self.new_menu.clone()),
            default_new: self.default_new.clone(),
            layout: Some(self.cfg.layout.clamped()),
            columns: Some(self.cfg.columns.clamped()),
            column_scope: self.cfg.column_scope,
            directory_columns: self.dir_columns.iter()
                .map(|(path, cfg)| (path.to_string_lossy().into_owned(), cfg.clamped()))
                .collect(),
            silent_start: self.cfg.silent_start,
            autostart: self.cfg.autostart,
            startup_mode: match self.startup_mode { 1 => "last", 2 => "ask", _ => "new" }.to_string(),
            staging: self.staging.iter().map(|x| x.to_string_lossy().into_owned()).collect(),
            favorites: self.favorites.iter().map(|x| x.to_string_lossy().into_owned()).collect(),
            menu_cfg: self.menu_cfg.clone(),
            // Never persist the flyout's open state: the next launch starts closed.
            stage_panel_open: false,
            window: self.window_rect,
            menu_material: self.cfg.menu_material,
            window_material: self.cfg.window_material,
            background: self.background.as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            background_dim: self.cfg.background_dim,
            plugin_settings: self.plugin_registry.saved_settings(),
            archive_status: self.archive_status.clone(),
            default_apps: self.default_apps.iter()
                .map(|(k, v)| (k.clone(), v.to_string_lossy().into_owned())).collect(),
            plugin_disabled: self.plugin_disabled.iter().cloned().collect(),
            plugin_uninstalled: self.plugin_uninstalled.iter().cloned().collect(),
            copy_policy: self.copy_policy,
            copy_threads: self.copy_threads,
            preview_key: self.cfg.preview_key,
            hover_preview: self.cfg.hover_preview,
            hover_delay_ms: self.cfg.hover_delay_ms,
            rename_click_ms: self.cfg.rename_click_ms,
            dialog_bar: None,
            dialog_mode: Some(self.cfg.dialog_mode),
            inject_dirs: self.inject_dirs.iter()
                .map(|p| p.to_string_lossy().into_owned()).collect(),
            dialog_bar_confirm: self.cfg.dialog_bar_confirm,
            fast_recycle: self.cfg.fast_recycle,
            menu_backdrop: self.cfg.menu_backdrop,
            menu_window: self.cfg.menu_window,
            menu_max_height: self.cfg.menu_max_height,
            folder_open_mode: self.cfg.folder_open_mode,
            restore_up_scroll: self.cfg.restore_up_scroll,
            restore_up_selection: self.cfg.restore_up_selection,
            visual_hidden: self.cfg.visual_hidden,
            visual_system: self.cfg.visual_system,
            visual_ntfs: self.cfg.visual_ntfs,
            // 只落两个原始值，归一化留到读取时做一次，避免写出「半个配置」。
            op_chart_active: self.cfg.op_chart.active,
            op_chart_colors: self.cfg.op_chart.colors,
        })
    }

    fn schedule_state_retry(&mut self) {
        self.dirty = true;
        self.state_retry_delay = next_state_retry_delay(self.state_retry_delay);
        self.state_retry_at = Some(Instant::now() + self.state_retry_delay);
    }

    /// Drain the single ordinary save. Only its generation may change retry
    /// state; changes made while it runs remain dirty for the next snapshot.
    fn poll_state_saves(&mut self) {
        if self.state_saves.is_empty() {
            return;
        }
        let result = match self.state_saves.pending_mut().expect("pending save exists")
            .receiver.try_recv()
        {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("state writer thread disconnected before completing the save".to_string())
            }
        };
        let ticket = self.state_saves.take().expect("pending save exists");
        if ticket.generation != self.state_generation {
            return;
        }
        match result {
            Ok(()) => {
                self.state_retry_delay = Duration::ZERO;
                self.state_retry_at = None;
            }
            Err(error) => {
                eprintln!("[ZenFile] failed to save state: {error}");
                self.schedule_state_retry();
            }
        }
    }

    fn maybe_save(&mut self) {
        if !should_persist_state(self.persist_paths, self.hot_mode)
            || !self.dirty
            || !self.state_saves.is_empty()
            || self.last_save.elapsed() < STATE_SAVE_DEBOUNCE
        {
            return;
        }
        if let Some(retry_at) = self.state_retry_at {
            if Instant::now() < retry_at {
                return;
            }
        }
        let Some(snapshot) = self.persisted_snapshot() else { return; };
        let merge_baseline = if self.merge_with_disk {
            self.startup_baseline.clone()
        } else {
            None
        };
        self.state_generation = self.state_generation.wrapping_add(1);
        let generation = self.state_generation;
        match self.state_writer.enqueue_with_options(snapshot, generation, merge_baseline, false) {
            Ok(ticket) => {
                self.state_saves.push(ticket);
                self.dirty = false;
                self.last_save = Instant::now();
                self.state_retry_at = None;
            }
            Err(error) => {
                eprintln!("[ZenFile] failed to enqueue state save: {error}");
                self.schedule_state_retry();
            }
        }
    }
}

const STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(1500);
const STATE_WRITE_MUTEX_TIMEOUT_MS: u32 = 120;
/// mini 版不含菜单模糊：旧配置文件里的材质一律归零，避免出现「设置里没有
/// 入口、但菜单仍然模糊」的错位状态。
#[cfg(not(feature = "plugins"))]
fn menu_material_setting(_persisted: u8) -> u8 { Material::None.as_u8() }
#[cfg(feature = "plugins")]
fn menu_material_setting(persisted: u8) -> u8 { Material::from_u8(persisted).as_u8() }

const EXIT_SAVE_WAIT: Duration = Duration::from_millis(120);
const STATE_RETRY_INITIAL: Duration = Duration::from_millis(500);
const STATE_RETRY_MAX: Duration = Duration::from_secs(8);
const STATE_TEMP_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// How long a real exit may take before the process is ended unconditionally.
/// Covers the final state write and the tray teardown; anything longer means
/// the run loop is stranded and the user would see a headless process stacking
/// up in Task Manager.
const EXIT_WATCHDOG_GRACE: Duration = Duration::from_millis(1500);

/// Arm the one-shot exit watchdog. It runs on its own thread and is never
/// disarmed: reaching the end of the timer means the normal shutdown path gave
/// up, not that the app is still busy.
fn arm_exit_watchdog() {
    static ARMED: std::sync::Once = std::sync::Once::new();
    ARMED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("zenfile-exit-watchdog".to_string())
            .spawn(|| {
                std::thread::sleep(EXIT_WATCHDOG_GRACE);
                std::process::exit(0);
            });
        if let Err(error) = spawned {
            eprintln!("[ZenFile] failed to start the exit watchdog: {error}");
        }
    });
}

static STATE_WRITE_LOCK: Mutex<()> = Mutex::new(());
static STATE_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn should_persist_state(persist_paths: bool, hot_mode: bool) -> bool {
    persist_paths && !hot_mode
}

fn next_state_retry_delay(current: Duration) -> Duration {
    if current.is_zero() {
        STATE_RETRY_INITIAL
    } else {
        (current * 2).min(STATE_RETRY_MAX)
    }
}

/// Rebase a hot window's snapshot onto the latest state document. A field is
/// unchanged only when it equals the startup baseline; objects merge recursively
/// while every other JSON value (including arrays) is an atomic field.
fn merge_persisted_with_disk(
    current: serde_json::Value,
    baseline: &serde_json::Value,
    disk: serde_json::Value,
) -> serde_json::Value {
    if current == *baseline {
        return disk;
    }
    match (current, baseline, disk) {
        (serde_json::Value::Object(current), serde_json::Value::Object(baseline),
         serde_json::Value::Object(disk)) => {
            let mut merged = serde_json::Map::new();
            for (key, current_value) in current {
                let value = match disk.get(&key) {
                    Some(disk_value) => merge_persisted_with_disk(
                        current_value,
                        baseline.get(&key).unwrap_or(&serde_json::Value::Null),
                        disk_value.clone(),
                    ),
                    None => current_value,
                };
                merged.insert(key, value);
            }
            // Preserve forward-compatible fields unknown to this build.
            for (key, disk_value) in disk {
                merged.entry(key).or_insert(disk_value);
            }
            serde_json::Value::Object(merged)
        }
        (current, _, _) => current,
    }
}

/// Whether a handed-off hot window became the main shell or stayed detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotOwnership {
    Main,
    Detached,
}

impl HotOwnership {
    fn from_claim(claimed: Option<bool>) -> Self {
        if claimed == Some(true) { Self::Main } else { Self::Detached }
    }

    const fn persist_paths(self) -> bool {
        matches!(self, Self::Main)
    }

    const fn owns_tray(self) -> bool {
        matches!(self, Self::Main)
    }
}

/// Cancellation is deliberately just an atomic publication. The writer's RAII
/// guards own temp cleanup, and the next startup removes orphaned old temp files.
struct StateWriteControl {
    cancelled: AtomicBool,
}

impl StateWriteControl {
    fn new() -> Self {
        Self { cancelled: AtomicBool::new(false) }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    fn ensure_active(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err("state write cancelled".into())
        } else {
            Ok(())
        }
    }
}

struct StateWriteRequest {
    body: Persisted,
    /// Some only after a successful hot handoff. The worker must read and parse
    /// the latest state.json under the write lock before applying this baseline.
    merge_baseline: Option<serde_json::Value>,
    /// Ordinary snapshots write+rename only. The final exit snapshot opts into
    /// sync_all so it does not leave the writer busy after the UI has moved on.
    sync_all: bool,
    completion: std::sync::mpsc::Sender<Result<(), String>>,
    control: Arc<StateWriteControl>,
}

struct StateSaveTicket {
    generation: u64,
    receiver: std::sync::mpsc::Receiver<Result<(), String>>,
    control: Arc<StateWriteControl>,
}

impl StateSaveTicket {
    fn cancel(&self) {
        self.control.cancel();
    }
}

/// Bound ordinary persistence to one unfinished ticket. New changes only set
/// `dirty`; the next poll admits a fresh snapshot after this one completes.
#[derive(Default)]
struct StateSaveQueue {
    pending: Option<StateSaveTicket>,
}

impl StateSaveQueue {
    fn is_empty(&self) -> bool {
        self.pending.is_none()
    }

    fn pending_mut(&mut self) -> Option<&mut StateSaveTicket> {
        self.pending.as_mut()
    }

    fn push(&mut self, ticket: StateSaveTicket) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(ticket);
        true
    }

    fn take(&mut self) -> Option<StateSaveTicket> {
        self.pending.take()
    }

    fn cancel_pending(&mut self) {
        if let Some(ticket) = self.pending.take() {
            ticket.cancel();
        }
    }
}

/// One FIFO writer thread per process. Ordinary saves are admitted one at a
/// time; exit cancels the pending ordinary ticket before queuing its snapshot.
struct StateWriter {
    sender: std::sync::mpsc::Sender<StateWriteRequest>,
}

impl StateWriter {
    fn spawn(path: PathBuf) -> Self {
        cleanup_stale_state_temps(&path, SystemTime::now());
        let (sender, receiver) = std::sync::mpsc::channel::<StateWriteRequest>();
        let worker_path = path.clone();
        let spawned = std::thread::Builder::new()
            .name("zenfile-state-writer".into())
            .spawn(move || {
                while let Ok(request) = receiver.recv() {
                    if request.control.cancelled.load(Ordering::Acquire) {
                        let _ = request.completion.send(Err("state write cancelled".into()));
                        continue;
                    }
                    let result = (|| {
                        let snapshot = serde_json::to_value(&request.body).map_err(|error| {
                            format!("failed to serialize current state snapshot: {error}")
                        })?;
                        let body = serde_json::to_string_pretty(&snapshot).map_err(|error| {
                            format!("failed to serialize current state snapshot: {error}")
                        })?;
                        write_state_file_at_controlled(
                            &worker_path,
                            &body,
                            request.merge_baseline.as_ref(),
                            request.sync_all,
                            &request.control,
                        )
                    })();
                    let _ = request.completion.send(result);
                }
            });
        if let Err(error) = spawned {
            eprintln!("[ZenFile] failed to start state writer thread: {error}");
        }
        Self { sender }
    }

    fn enqueue(&self, body: Persisted, generation: u64) -> Result<StateSaveTicket, String> {
        self.enqueue_with_options(body, generation, None, false)
    }

    fn enqueue_with_options(
        &self,
        body: Persisted,
        generation: u64,
        merge_baseline: Option<serde_json::Value>,
        sync_all: bool,
    ) -> Result<StateSaveTicket, String> {
        let (completion, receiver) = std::sync::mpsc::channel();
        let control = Arc::new(StateWriteControl::new());
        self.sender
            .send(StateWriteRequest {
                body,
                merge_baseline,
                sync_all,
                completion,
                control: Arc::clone(&control),
            })
            .map_err(|_| "state writer thread is unavailable".to_string())?;
        Ok(StateSaveTicket {
            generation,
            receiver,
            control,
        })
    }
}

fn complete_before_deadline<T>(
    deadline: Instant,
    compute: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    let value = compute()?;
    if Instant::now() >= deadline {
        return None;
    }
    Some(value)
}

fn wait_for_state_save<T>(
    receiver: &mut std::sync::mpsc::Receiver<T>,
    deadline: Instant,
) -> Option<T> {
    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

fn state_temp_path(path: &Path) -> PathBuf {
    let sequence = STATE_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state.json".to_string());
    path.with_file_name(format!(
        "{file_name}.{}.{sequence}.tmp",
        std::process::id()
    ))
}

fn state_temp_pid(target: &Path, candidate: &Path) -> Option<u32> {
    if candidate.extension().and_then(|ext| ext.to_str()) != Some("tmp") {
        return None;
    }
    let target_name = target.file_name()?.to_string_lossy();
    let candidate_name = candidate.file_name()?.to_string_lossy();
    let rest = candidate_name.strip_prefix(&format!("{target_name}."))?;
    let mut parts = rest.split('.');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let sequence = parts.next()?;
    if sequence.is_empty() || parts.next() != Some("tmp") || parts.next().is_some() {
        return None;
    }
    Some(pid)
}

#[cfg(windows)]
fn state_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Access denied still proves that the process exists.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let alive = GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(handle);
        alive
    }
}

#[cfg(not(windows))]
fn state_process_alive(pid: u32) -> bool {
    pid == std::process::id()
}

/// Remove only old temp files whose owning process is gone. A live PID is
/// always preserved, even when its temp file is older than the cutoff.
fn cleanup_stale_state_temps(target: &Path, now: SystemTime) {
    let Some(dir) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return;
    };
    let cutoff = now
        .checked_sub(STATE_TEMP_MAX_AGE)
        .unwrap_or(std::time::UNIX_EPOCH);
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let candidate = entry.path();
        if !entry.file_type().map(|kind| kind.is_file()).unwrap_or(false) {
            continue;
        }
        let Some(pid) = state_temp_pid(target, &candidate) else { continue; };
        if state_process_alive(pid) {
            continue;
        }
        let modified = match std::fs::metadata(&candidate).and_then(|meta| meta.modified()) {
            Ok(modified) => modified,
            Err(_) => continue,
        };
        if modified <= cutoff {
            let _ = std::fs::remove_file(&candidate);
        }
    }
}

struct TempFileGuard(Option<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
struct NamedMutexGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for NamedMutexGuard {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateMutexW and is owned solely by
        // this guard until Drop closes it exactly once. ReleaseMutex must run
        // first: another process may still hold a handle to the named object,
        // in which case CloseHandle alone leaves ownership with this thread.
        unsafe {
            use windows_sys::Win32::System::Threading::ReleaseMutex;
            let _ = ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
fn acquire_state_file_mutex() -> Result<Option<NamedMutexGuard>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

    let name = std::ffi::OsStr::new("Local\\ZenFile_StateJson_Write")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    // SAFETY: `name` is a valid NUL-terminated UTF-16 string and remains alive
    // for the CreateMutexW call. A null security attributes pointer requests
    // the default security descriptor.
    let handle: HANDLE = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
    if handle.is_null() {
        // SAFETY: GetLastError only reads thread-local state.
        let error = unsafe { GetLastError() };
        return Err(format!("CreateMutexW failed with Win32 error {error}"));
    }
    // SAFETY: `handle` is a live mutex handle owned by this function.
    let wait = unsafe { WaitForSingleObject(handle, STATE_WRITE_MUTEX_TIMEOUT_MS) };
    match wait {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(NamedMutexGuard(handle))),
        WAIT_TIMEOUT => {
            // SAFETY: no thread owns this handle after this close.
            unsafe { CloseHandle(handle); }
            Ok(None)
        }
        _ => {
            // SAFETY: GetLastError only reads thread-local state; the handle is
            // still owned here and is closed immediately afterwards.
            let error = unsafe { GetLastError() };
            unsafe { CloseHandle(handle); }
            Err(format!("WaitForSingleObject failed with Win32 error {error}"))
        }
    }
}

/// Atomically write one snapshot. Ordinary saves write+rename only; the final
/// exit save additionally syncs the temporary file before rename. The process
/// mutex and Windows named mutex serialize both threads and other processes.
fn write_state_file_at(path: &Path, body: &str) -> Result<(), String> {
    write_state_file_at_controlled(path, body, None, false, &StateWriteControl::new())
}

fn write_state_file_at_controlled(
    path: &Path,
    body: &str,
    merge_baseline: Option<&serde_json::Value>,
    sync_all: bool,
    control: &StateWriteControl,
) -> Result<(), String> {
    control.ensure_active()?;
    let _process_guard = STATE_WRITE_LOCK
        .lock()
        .map_err(|_| "state write mutex was poisoned".to_string())?;

    #[cfg(windows)]
    let _named_guard = match acquire_state_file_mutex()? {
        Some(guard) => guard,
        None => return Err("timed out waiting for the cross-process state write mutex".into()),
    };
    control.ensure_active()?;

    // Read + parse + recursive merge all happen on the writer thread while the
    // same locks that protect rename are held. Any failure is returned without
    // touching the target, so a corrupt/unreadable disk document can never make
    // the UI fall back to overwriting it with a stale prewarm snapshot.
    let merged_body;
    let body = if let Some(baseline) = merge_baseline {
        let latest_text = std::fs::read_to_string(path)
            .map_err(|error| format!("failed to read {} for merge: {error}", path.display()))?;
        let latest = serde_json::from_str::<serde_json::Value>(&latest_text)
            .map_err(|error| format!("failed to parse {} for merge: {error}", path.display()))?;
        let current = serde_json::from_str::<serde_json::Value>(body)
            .map_err(|error| format!("failed to parse current state snapshot for merge: {error}"))?;
        let merged = merge_persisted_with_disk(current, baseline, latest);
        merged_body = serde_json::to_string(&merged)
            .map_err(|error| format!("failed to serialize merged state snapshot: {error}"))?;
        merged_body.as_str()
    } else {
        body
    };
    control.ensure_active()?;

    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("failed to create {}: {error}", dir.display()))?;
    }

    use std::io::{ErrorKind, Write as _};
    let (tmp, mut file) = {
        let mut attempt = 0;
        loop {
            control.ensure_active()?;
            let candidate = state_temp_path(path);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                };
                options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
            }
            match options.open(&candidate) {
                Ok(file) => break (candidate, file),
                Err(error) if error.kind() == ErrorKind::AlreadyExists && attempt < 32 => {
                    attempt += 1;
                }
                Err(error) => {
                    return Err(format!("failed to create temporary state file: {error}"));
                }
            }
        }
    };
    let mut cleanup = TempFileGuard(Some(tmp.clone()));
    control.ensure_active()?;
    file.write_all(body.as_bytes())
        .map_err(|error| format!("failed to write temporary state file {}: {error}", tmp.display()))?;
    if sync_all {
        file.sync_all()
            .map_err(|error| format!("failed to sync temporary state file {}: {error}", tmp.display()))?;
    }
    // Cancellation is cooperative at syscall boundaries. Once write_all,
    // sync_all or rename has started it is not forcibly interrupted; the RAII
    // guard removes the temp file on every pre-rename error path.
    control.ensure_active()?;
    drop(file);
    control.ensure_active()?;
    std::fs::rename(&tmp, path)
        .map_err(|error| format!("failed to replace {}: {error}", path.display()))?;
    cleanup.0 = None;
    Ok(())
}

fn trim_due(suspended: bool, busy: bool, idle: Duration, since_trim: Duration) -> bool {
    !busy
        && since_trim >= Duration::from_secs(45)
        && (suspended || idle >= Duration::from_secs(12))
}

// ---------------------------------------------------------------------------
// 全盘索引：自动重建的门控判定（纯函数；单测见文件末尾 `index_gate_tests`）
// ---------------------------------------------------------------------------
//
// 宿主只在「周期到点 && 输入空闲 && 处于允许的时间段」三条同时成立时才自己
// 发起重建。三个条件都是**与**关系，任何一条不满足就整轮跳过——不排队、不
// 补扫，避免用户从会议/休眠回来后被连扫好几次。

/// 一帧的输入探针。单独成结构体是为了让 `frame_has_user_input` 可单测。
struct InputProbe {
    events: usize,
    pointer_delta: egui::Vec2,
    pointer_down: bool,
}

/// 本帧是否发生了键鼠输入（= 空闲计时该被重置）。
///
/// egui 的 `InputState::events` 只由窗口后端推入（指针移动、按键、滚轮、文本、
/// 拖放、焦点变化），宿主侧没有任何 `events.push`，所以「有事件」等价于「用户
/// 碰了键盘或鼠标」；纯重绘帧的 `events` 恒为空，不会被误判成活跃。
fn frame_has_user_input(p: InputProbe) -> bool {
    p.events > 0 || p.pointer_down || p.pointer_delta != egui::Vec2::ZERO
}

/// 严格的 `HH:MM` 解析，返回「当天第几分钟」。
///
/// 与插件 DLL 的 `index::parse_hhmm` 同一条规则（恰好 5 个 ASCII 字节、第 3 位
/// 是 `:`、小时 00–23、分钟 00–59）：`2:00` / `24:00` / `02:60` / 全角冒号一律
/// 非法。设置页用同一个函数做输入校验，免得「界面收下了、DLL 却不认」。
pub(crate) fn parse_hhmm(s: &str) -> Option<u32> {
    let b = s.trim().as_bytes();
    if b.len() != 5 || b[2] != b':' { return None; }
    if !b[0].is_ascii_digit() || !b[1].is_ascii_digit()
        || !b[3].is_ascii_digit() || !b[4].is_ascii_digit() { return None; }
    let h = (b[0] - b'0') as u32 * 10 + (b[1] - b'0') as u32;
    let m = (b[3] - b'0') as u32 * 10 + (b[4] - b'0') as u32;
    if h > 23 || m > 59 { return None; }
    Some(h * 60 + m)
}

/// 时间段门控：`now` 为本地时间「当天第几分钟」。
///
/// * 未开启 `auto_schedule` → 放行；
/// * 起止相等（如 02:00–02:00）→ 视为全天；
/// * `start < end` → 同一天窗口 `[start, end)`；
/// * `start > end` → **跨午夜**窗口，22:00–03:00 即 `now >= 22:00 || now < 03:00`。
///
/// 起点含、终点不含：22:00–03:00 在 02:59 允许、03:00 停止。配置非法（解析
/// 失败）时按「不限制」处理——宁可按周期扫，也不要因为输错一个字符让自动索引
/// 永久失效（用户根本不会去查这个）。
pub(crate) fn schedule_window_open(
    auto_schedule: bool, start: Option<u32>, end: Option<u32>, now: u32,
) -> bool {
    if !auto_schedule { return true; }
    let (Some(s), Some(e)) = (start, end) else { return true };
    if s == e { return true; }
    if s < e { now >= s && now < e } else { now >= s || now < e }
}

/// 空闲门控：`auto_idle` 关闭时放行；开启时要求「距最后一次键鼠输入 ≥
/// `idle_minutes` 分钟」**且**当前没有进行中的文件操作。
///
/// 这里的"空闲"是**本窗口空闲**：只统计 ZenFile 窗口内的键鼠事件（见
/// `frame_has_user_input`），用户切到别的程序里忙碌时本窗口照样算空闲。想知道
/// 系统级空闲得调 `GetLastInputInfo`，需要新依赖，本轮不做。
///
/// 复制 / 移动 / 删除 / 解压和全盘扫描抢同一批磁盘，前台操作还在跑就开扫只会
/// 让两边都变慢，所以 `ops` 一忙就一律不扫。
pub(crate) fn idle_gate_open(
    auto_idle: bool, since_input: Duration, idle_minutes: u64, ops_busy: bool,
) -> bool {
    if !auto_idle { return true; }
    if ops_busy { return false; }
    since_input >= Duration::from_secs(idle_minutes.saturating_mul(60))
}

/// 空闲门的真正起点：**最后一次本窗口键鼠输入**与**门控参数最后一次被改动**
/// 里更晚的那个。
///
/// 只用前者会在「刚打开开关 / 刚改 `idle_minutes`」时拿一个很旧的戳去比，
/// 空闲门第一帧就通过 → 立刻自动全盘重建；只用后者则用户一直在用电脑也照样
/// 开扫。取二者较晚的那个，两种情况都不会误判。
pub(crate) fn index_idle_origin(last_input: Instant, gate_at: Instant) -> Instant {
    if last_input > gate_at { last_input } else { gate_at }
}

/// 门控参数的签名：`tick_index` 每帧算一次，和上一帧的比较。
///
/// 用来判断「用户刚动过门控设置」。签名里只放**门控本身**的参数（空闲门、
/// 时间段门）：周期门有自己的时钟（`index_build_at`，每次重建都会归零），不需要
/// 参与比较；「启用 / 停用」这条边由 `sync_index_plugin` 与设置写入分支显式调用
/// `reset_index_idle` 处理。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct IndexGateSig {
    auto_idle: bool,
    idle_minutes: u64,
    auto_schedule: bool,
    start: Option<u32>,
    end: Option<u32>,
}

impl IndexGateSig {
    /// 门控参数是否与上次不同（`None` = 还没看到过，视为变化）。
    pub(crate) fn changed_from(self, prev: Option<Self>) -> bool {
        prev != Some(self)
    }
}

/// 周期门：距上次重建是否已超过 `interval_min` 分钟（0 = 只手动重建）。
pub(crate) fn interval_gate_open(interval_min: u64, since_build: Duration) -> bool {
    interval_min > 0 && since_build >= Duration::from_secs(interval_min.saturating_mul(60))
}

/// 三道门的汇总：**与**关系，全部满足才允许宿主自己发起重建。
///
/// `plugin_on` 合并了「插件启用」与 `auto_rebuild` 两个开关，`running` 保证
/// 扫描进行中不再叠一次。
pub(crate) fn index_auto_due(
    plugin_on: bool, running: bool, interval_due: bool, idle_ok: bool, window_ok: bool,
) -> bool {
    plugin_on && !running && interval_due && idle_ok && window_ok
}

/// 本地时间「当天第几分钟」。时间段门控只需要分钟精度。
fn local_minute_of_day() -> u32 {
    use chrono::Timelike;
    let t = chrono::Local::now().time();
    t.hour() * 60 + t.minute()
}

/// Translate a remappable command into the same Action the menus emit, so
/// shortcuts and mouse interactions can never drift apart.
fn cmd_action(cmd: Cmd, leaf: u64, index: usize) -> Action {
    match cmd {
        Cmd::NewTab => Action::NewTab { leaf, path: None },
        Cmd::NewWindow => Action::NewWindow { path: None },
        Cmd::DuplicateTab => Action::DuplicateTab { leaf, index },
        Cmd::DetachTab => Action::DetachTab { leaf, index },
        Cmd::CloseTab => Action::CloseTab { leaf, index },
        Cmd::CloseOtherTabs => Action::CloseOtherTabs { leaf, index },
        Cmd::CloseRightTabs => Action::CloseTabsRight { leaf, index },
        Cmd::NextTab => Action::ActivateRelative { leaf, delta: 1 },
        Cmd::PrevTab => Action::ActivateRelative { leaf, delta: -1 },
        Cmd::RefreshTab => Action::RefreshTab { leaf, index },
        Cmd::Back => Action::Back { leaf },
        Cmd::Forward => Action::Forward { leaf },
        Cmd::Up => Action::Up { leaf },
        Cmd::FocusAddress => Action::FocusAddress,
        Cmd::FocusSearch => Action::FocusSearch,
        Cmd::OpenSelected => Action::OpenSelected { leaf },
        Cmd::SelectAll => Action::SelectAll { leaf },
        Cmd::CopySel => Action::CopySel { leaf },
        Cmd::CutSel => Action::CutSel { leaf },
        Cmd::Paste => Action::Paste { leaf },
        Cmd::ShowProperties => Action::ShowPropertiesSelected { leaf },
        Cmd::DeleteSel => Action::DeleteSel { leaf },
        Cmd::RenameStart => Action::RenameStart { leaf, path: None },
        Cmd::Refresh => Action::Refresh { leaf },
        Cmd::NewFolder => Action::NewFolder { leaf },
        Cmd::CopyPath => Action::CopyPath { leaf },
        Cmd::OpenWith => Action::OpenWithCurrent { leaf },
        Cmd::ToggleHidden => Action::ToggleHidden,
        Cmd::ToggleProtected => Action::ToggleProtected,
        Cmd::OpenSettings => Action::OpenSettings,
        Cmd::ViewDetails => Action::SetViewMode(ViewMode::Details),
        Cmd::ViewList => Action::SetViewMode(ViewMode::List),
        Cmd::ViewIcons => Action::SetViewMode(ViewMode::Large),
        Cmd::TogglePreview => Action::TogglePreview,
        Cmd::Quit => Action::Quit,
    }
}

    /// 让「完全接管」的全局钩子和当前的接管方式一致。
    ///
    /// 只有 mode == 2 才装钩子；离开这个模式立刻卸掉——常驻一个全局钩子会
    /// 往每个带消息泵的进程里塞 DLL，不能当成默认状态。
fn sync_dialog_hook(app: &mut App) {
        let want = app.cfg.dialog_mode == 2;
        if want == crate::inject::hook_active() { return; }
        let ok = crate::inject::ensure_hook(want);
        crate::inject::set_hook_active(ok);
        if want && !ok {
            app.shell_feedback = Some((false, "无法注入：钩子 DLL 加载失败".to_string()));
        }
    }

    /// 重扫「注入应用」里的目录，记录每个目录里会弹文件框的组件。
fn rescan_inject(app: &mut App) {
        app.inject_scan = app.inject_dirs.iter()
            .map(|d| {
                let comps = crate::inject::scan(d);
                let names = comps.iter()
                    .map(|c| c.path.file_name().map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default())
                    .collect::<Vec<_>>();
                (d.clone(), names)
            })
            .collect();
    }

    /// 预览的键鼠输入：先在设置里捕获绑定，再判触发键。
    ///
    /// 遮罩打开时再按一次预览键 = 关闭；捕获状态下下一个键（或鼠标中键/
    /// 侧键）直接成为绑定，Esc 取消。
    fn handle_preview_input(app: &mut App, ctx: &Context) {
        // 淡出播完就真正移除（绘制那边只按 closing 算 alpha）。
        if let Some(p) = app.preview.as_ref() {
            if let Some(t) = p.closing {
                if t.elapsed().as_secs_f32() >= crate::ui::PREVIEW_EXIT_SECS {
                    app.preview = None;
                }
            }
        }
        if app.preview_capture {
            let mut picked: Option<u8> = None;
            let mut cancel = false;
            let mut events: Vec<egui::Event> = Vec::new();
            ctx.input(|i| events = i.events.clone());
            for ev in &events {
                match ev {
                    egui::Event::Key { key, pressed: true, .. } => {
                        if *key == egui::Key::Escape { cancel = true; }
                        else if let Some(c) = crate::previewkey::code_for_key(*key) {
                            picked = Some(c);
                        }
                    }
                    egui::Event::PointerButton { button, pressed: true, .. } => {
                        if let Some(c) = crate::previewkey::code_for_button(*button) {
                            picked = Some(c);
                        }
                    }
                    _ => {}
                }
            }
            if cancel {
                app.preview_capture = false;
                app.dirty = true;
            } else if let Some(code) = picked {
                app.cfg.preview_key = code;
                app.preview_capture = false;
                app.dirty = true;
            }
            return;
        }

        // 正在改名 / 输地址 / 搜索 / 有对话框时不抢键。
        let busy = app.rename.is_some() || app.address_editing || app.open_with.is_some()
            || app.confirm.is_some() || app.verify.is_some();
        if busy { return; }

        let code = app.cfg.preview_key;
        if code == 0 { return; }
        let hit = if let Some(k) = crate::previewkey::egui_key(code) {
            ctx.input(|i| i.key_pressed(k))
        } else if let Some(b) = crate::previewkey::egui_button(code) {
            ctx.input(|i| i.pointer.button_pressed(b))
        } else { false };
        if !hit { return; }

        if app.preview.is_some() {
            // 已在淡出：再按一次直接收尾，不再排队。
            let closing = app.preview.as_ref().map(|p| p.closing.is_some()).unwrap_or(false);
            app.preview = None;
            app.dirty = true;
            let _ = closing;
            return;
        }
        let entry = app.active_tab().and_then(|t| {
            let path = t.view.selection.iter().next()?.clone();
            t.view.entries.iter().find(|e| e.path == path).cloned()
        });
        if let Some(entry) = entry {
            app.preview = Some(crate::ui::PreviewState {
                entry, born: std::time::Instant::now(), closing: None,
            });
            app.dirty = true;
        }
    }


impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // 独立菜单窗/子菜单窗的圆角走「借背景」：窗口隐藏帧把
        // 背后的真实桌面抓成贴图，显示时铺满整窗，卡片自绘细弧叠上去 ——
        // 所以清屏色在那些窗口里只会出现在「贴图与卡片都没盖到」的角落，
        // 这里统一给不透明底色兜底。清屏色留全透明没用：`clear_color` 拿不到
        // 当前 viewport（eframe 在 `update` 之前调用它），而且 Win10 的 glow
        // 交换链本就按不透明窗合成（实测 `with_transparent` + alpha=0 仍黑）。
        // 默认**永远不透明**：Win10 的 glow 交换链没有逐像素 alpha，
        // `with_transparent` 会被 DWM 合成成纯黑（用户实测主界面全黑）。
        // 窗口/菜单模糊都走「自研」：窗口底是真实壁纸的模糊切片，菜单底
        // 回读主窗口自己的画面，两者都不需要透明清屏。只有用户显式选择
        // 「系统 DWM」且它真的启用成功时才透明——那是唯一能透出 DWM 背板
        // 的场景，失败即回退不透明（自研菜单回读要求不透明，否则回读到
        // 的是黑）。
        let on = self.cfg.menu_backdrop == 0
            && self.sys_backdrop_ok
            && self.sys_backdrop.map(|s| s.0)
                != Some(crate::sysbackdrop::Kind::None);
        let c = if on { egui::Color32::TRANSPARENT } else { self.theme.list_bg };
        c.to_normalized_gamma_f32()
    }


    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        // env-gated 帧诊断：ZF_FRAME_DIAG=1 时收集各阶段耗时，每 240 帧
        // 汇总写临时文件。正常运行为空操作（一次 atomic 读）。
        let mut fdiag = FrameDiag::start();

        // Reap background persistence results before any early return. A failed
        // latest snapshot restores `dirty` and schedules bounded backoff.
        self.poll_state_saves();
        // 索引页两个后台会话（清空 / 选择器）的结果也必须早点收：任何一帧
        // 提前 return 都不能让「正在清空…」「等待选择…」卡在界面上。
        self.poll_index_ops(ctx);
        // 「打开方式浏览 / 自定义背景」两处非阻塞选择器同样要早点收：与索引页
        // 那套完全独立（各自的槽位与提示），任何一帧提前 return 都不能让
        // 「等待选择…」卡在界面上。
        self.poll_ui_picks(ctx);
        self.poll_recovery(ctx);

        // A handoff frame has presented by the time the next update starts.
        // Only now may this process release its single-instance slot and create
        // the replacement hot window.
        let mut handoff_complete = false;
        if let Some(handoff) = self.hot_handoff.as_mut() {
            handoff_complete = crate::hotwindow::complete_hot_handoff_after_present(
                handoff,
                crate::hotwindow::release_hot_instance,
                crate::hotwindow::ensure_hot,
            );
            hot_trace("handoff_complete_check", || format!("complete={handoff_complete}"));
        }
        if handoff_complete {
            hot_trace("handoff_complete_release", || "releasing hot instance and stopping watcher".into());
            self.hot_handoff = None;
            crate::hotwindow::stop_command_watcher();
            if let Some(mut guard) = self.prewarm_window_guard.take() {
                guard.restore();
            }
            let activated = tray::activate_hwnd(self.hwnd);
            hot_trace("handoff_foreground", || format!("hwnd={:#x} activated={activated}", self.hwnd));
            hot_trace("handoff_complete_released", || "foreground restored".into());
        }

        // Emit at most one handoff action per update. In particular, Title must
        // reach winit before opacity is restored and before Visible(true).
        if let Some(handoff) = self.hot_handoff.as_mut() {
            if let Some(action) = handoff.next_action() {
                hot_trace("handoff_next_action", || format!("action={action:?}"));
                match action {
                    crate::hotwindow::HotHandoffAction::Title(title) => {
                        hot_trace("handoff_title_send", || format!("title={title:?}"));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
                    }
                    crate::hotwindow::HotHandoffAction::AllowVisible => {
                        hot_trace("handoff_allow_visible", || "restoring alpha/exstyle".into());
                        if let Some(guard) = &self.prewarm_window_guard {
                            guard.allow_visible();
                            hot_trace("handoff_allow_visible_done", || "guard.allow_visible returned".into());
                        } else {
                            hot_trace("handoff_allow_visible_missing_guard", || "visibility guard missing".into());
                            eprintln!("ZenFile: hot handoff lost its prewarm guard");
                        }
                    }
                    crate::hotwindow::HotHandoffAction::Visible => {
                        hot_trace("handoff_visible_send", || "ViewportCommand::Visible(true)".into());
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                }
            }
            // AwaitingTitle intentionally emits no command; keep the update
            // loop alive so the next phase still runs.
            ctx.request_repaint();
        }

        if self.hot_mode {
            let ready_before = self.hot_ready_phase;
            match crate::hotwindow::advance_hot_ready_phase(&mut self.hot_ready_phase) {
                crate::hotwindow::HotReadyUpdate::PublishReady => {
                    hot_trace("hot_ready_publish", || format!("phase={:?}", self.hot_ready_phase));
                    crate::hotwindow::mark_ready(std::process::id());
                }
                crate::hotwindow::HotReadyUpdate::None => {}
            }
            if ready_before != self.hot_ready_phase {
                hot_trace("hot_ready_phase_changed", || format!("from={ready_before:?} to={:?}", self.hot_ready_phase));
            }
        }

        // 窗口重新获得焦点时同步一次系统文件剪贴板，跨窗口粘贴的按钮
        // 可用性才会跟着另一个窗口的 Ctrl+C 更新。
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.window_focused {
            if let Some((paths, cut)) = crate::native_drag::read_file_clipboard() {
                self.clipboard.paths = paths;
                self.clipboard.cut = cut;
            }
        }
        self.window_focused = focused;
        // A command may only hand off a hot window after its first transparent
        // frame was submitted and presented.
        if self.hot_mode && self.hot_ready_phase.is_ready() {
            hot_trace("command_poll", || "ready=true".into());
            let command = crate::hotwindow::take_command();
            hot_trace("command_poll_result", || format!("command={command:?}"));
            if let Some(command) = command {
                hot_trace("command_consumed", || format!("command={command:?}"));
                if self.prewarm_window_guard.is_none() {
                    hot_trace("command_abort_missing_guard", || "prewarm guard is None".into());
                    eprintln!("ZenFile: refusing hot handoff without visibility guard");
                    return;
                }
                // A prewarmed process only becomes the persistent main shell
                // if it can claim the main-instance slot. Otherwise it remains
                // a detached window and must never overwrite state.json.
                hot_trace("ownership_claim_enter", || "try_claim_single_instance".into());
                let ownership = HotOwnership::from_claim(tray::try_claim_single_instance());
                hot_trace("ownership_claim_exit", || format!("ownership={ownership:?}"));
                self.persist_paths = ownership.persist_paths();
                self.startup_tasks_pending =
                    startup_tasks_for_ownership(self.hot_mode, ownership);
                self.startup_tasks_at = None;
                if ownership.owns_tray() {
                    self.merge_with_disk = true;
                    self.dirty = true;
                }
                self.hot_mode = false;
                self.suspended = false;
                let leaf = self.active_leaf;
                let path = match command {
                    crate::hotwindow::OpenCommand::ThisPc => zenfile_core::model::this_pc_path(),
                    crate::hotwindow::OpenCommand::Path(path) => path,
                };
                let current = self.tree.pane(leaf).map(|pane| pane.tab().path.clone());
                hot_trace("command_path_resolved", || format!("leaf={leaf} path={} current={current:?}", path.display()));
                if current.as_ref() != Some(&path) {
                    self.load_path(ctx, leaf, path.clone(), true);
                }
                // 先按旧标题 ZenFileHot 计算，避免把即将显示的自己算进已有窗口。
                hot_trace("cascade_enter", || "tray::cascade_pos".into());
                let cascade = tray::cascade_pos();
                hot_trace("cascade_exit", || format!("cascade={cascade:?}"));
                if let Some((x, y)) = cascade {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                        egui::pos2(x, y),
                    ));
                }
                // Queue only the title in this update. The following updates
                // restore opacity and then show the viewport, so the old
                // ZenFileHot title can never flash in the handed-off shell.
                hot_trace("handoff_create_enter", || format!("ready_phase={:?}", self.hot_ready_phase));
                let Some(mut handoff) = crate::hotwindow::HotHandoff::for_ready_phase(
                    format!("{} — {}", crate::edition::PRODUCT, folder_name(&path)),
                    self.hot_ready_phase,
                ) else {
                    hot_trace("handoff_create_refused", || "ready phase cannot hand off".into());
                    eprintln!("ZenFile: refusing handoff before first-frame presentation");
                    return;
                };
                hot_trace("handoff_created", || "HotHandoff::for_ready_phase returned Some".into());
                if let Some(action) = handoff.next_action() {
                    hot_trace("handoff_initial_action", || format!("action={action:?}"));
                    match action {
                        crate::hotwindow::HotHandoffAction::Title(title) => {
                            hot_trace("handoff_initial_title_send", || format!("title={title:?}"));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
                        }
                        _ => unreachable!("a new handoff always starts with Title"),
                    }
                }
                self.hot_handoff = Some(handoff);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                self.last_activity = Instant::now();
                ctx.request_repaint();
                hot_trace("command_handoff_queued", || "title queued and repaint requested".into());
            }
        }
        // 首次进入 update 才知道真实 DPI：这里拉起对话框探测线程。
        if !self.dlgbar_started && !self.hot_mode {
            self.dlgbar_started = true;
            sync_dialog_hook(self);
            if !self.inject_dirs.is_empty() { rescan_inject(self); }
            crate::dlgbar::start_poller(ctx.pixels_per_point());
            // 位置由 Win32 线程直接搬（8ms），比等 egui 重绘跟得紧。
            crate::dlgbar::start_follower(ctx.pixels_per_point());
        }
        // AI 回复在后台线程里跑；这里只把结果并入消息，界面不必等待。
        self.ai.poll_reply();
        // 每个活动帧都把「当前目录 + 选中项」写进 AI 状态：发送时注入提示，
        // 模型便永远看到用户此刻真正所在的目录。
        if self.ai.open {
            let (path, sel) = self.tree.pane(self.active_leaf)
                .map(|p| {
                    let t = p.tab();
                    (t.path.clone(), t.view.selection.iter().cloned().collect::<Vec<_>>())
                })
                .unwrap_or_default();
            // 虚拟页（::{ZENFILE-…}）没有真实文件系统，不要拿去枚举。
            let real = !path.as_os_str().is_empty()
                && !path.to_string_lossy().starts_with("::");
            if real && path != self.ai.dir_ctx.path {
                self.ai.dir_ctx = crate::ai::DirContext::collect(&path, &sel);
            } else if path == self.ai.dir_ctx.path && !sel.is_empty() {
                // 目录没变但选中项变了：只更新选中名，不重新枚举整目录。
                self.ai.dir_ctx.selected = sel.iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect();
            }
        }
        // 模型提议的文件操作：交给 ZenFile 自己的动作队列执行。
        if !self.ai.out_ops.is_empty() {
            let ops = std::mem::take(&mut self.ai.out_ops);
            for op in ops {
                self.apply_one(ctx, Action::RunAiOp(op));
            }
        }
        // 模型列表拉取同样走后台；结果并入正在编辑的草稿。
        self.ai.poll_fetch();
        // 提供商 / 模型改动：写回插件设置并落盘（按变更触发，不逐帧写）。
        if self.ai.dirty {
            self.ai.dirty = false;
            for (k, v) in crate::ai::persist_pairs(&self.ai) {
                zenfile_core::plugins::PluginHost::set_setting(
                    &mut self.plugin_registry, "zenfile.ai", &k, &v);
            }
            self.flush_state();
        }
        // 没有对话框时界面会睡过去，探测结果就没人消费了。开了一条 250ms 的
        // 心跳，让它有机会发现「打开了对话框」这件事；有对话框时 draw_dialog_bar
        // 自己会提到 16ms。
        if self.cfg.dialog_mode == 1 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        // 菜单背景是纯主题色圆角渐变，不再有 grab-pass / 材质贴图 / 低频重绘。
        // 另一个窗口把标签拖进本窗口：读取一次性投送文件并新建标签。
        // Task Manager: sample processes once a second only while at least one
        // leaf shows the page. Sampling itself runs on a background worker.
        if self.last_proc_poll.elapsed() >= crate::taskprefs::refresh_interval() {
            self.last_proc_poll = Instant::now();
            let mut ids = Vec::new();
            self.tree.leaf_ids(&mut ids);
            let visible = ids.into_iter().any(|id| {
                self.tree.pane(id)
                    .map(|p| is_tasks(&p.tab().path))
                    .unwrap_or(false)
            });
            if visible {
                crate::procman::refresh(false);
                crate::sysmon::refresh(false);
                crate::sysservices::refresh(false);
                crate::sysconnections::refresh(false);
                crate::taskhistory::sample();
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        if self.last_ipc_poll.elapsed() >= std::time::Duration::from_millis(350) {
            self.last_ipc_poll = std::time::Instant::now();
            for path in ipc_collect_tabs(std::process::id()) {
                let leaf = self.active_leaf;
                self.apply_one(ctx, Action::NewTab { leaf, path: Some(path) });
            }
        }
        // Expire a finished close animation BEFORE any Draw is built, so no
        // frame can ever paint a ghost after its fade has completed. The
        // expired frame and the following CLEAR_FRAMES frames are identical
        // menu-free frames, which flushes stale compositor buffers.
        let now = Instant::now();
        self.menu_exit.begin_frame(now);
        // Authoritative menu state at the end of the previous frame. The close
        // edge is consumed exactly once at the end of THIS frame, and the next
        // frame's snapshot becomes `None`, so it can never be counted twice.
        let menu_before = self.menu;
        menu_trace::frame_start(menu_before, self.menu_exit.epoch(), self.menu_exit.alpha(now));
        self.sync_press(ctx);
        // A queued OLE handoff runs HERE, at the very start of a frame. The
        // PREVIOUS frame was painted and swapped without an in-window drag
        // ghost, so the blocking DoDragDrop loop cannot leave a stale ghost
        // frozen on screen next to the OLE image. Its result is consumed by
        // draw_global_drag after this frame's hit rects are rebuilt.
        if let Some((paths, copy)) = self.press.ole_pending.take() {
            if self.reject_cloud_local_operation(ctx, &paths) {
                self.press.swallow_release = true;
                self.press.gesture_locked = false;
                self.press.press_at = None;
                self.press.marquee = None;
                self.press.file_drag = None;
            } else {
                let icon = ui::build_drag_icon(&paths);
                let res = crate::native_drag::start(&paths, copy, icon);
                self.press.swallow_release = true;
                self.press.gesture_locked = true;
                self.press.press_at = None;
                self.press.marquee = None;
                self.press.file_drag = None;
                self.press.ole_result = Some((paths, res));
                ctx.request_repaint();
            }
        }
        self.press.closing_tabs.retain(|(_, _, _, _, t)| t.elapsed() < Duration::from_millis(220));
        if !self.suspended {
            self.thumbs.tick(ctx);
            self.prop_thumbs.tick(ctx);
        } else {
            // 预热窗靠「可见但全透明」维持渲染循环；
            // 这里只负责把不透明度压回 0，防止外部改动（缩放、主题、DPI）把
            // 一个本该看不见的窗口重新点亮。
            if self.hwnd != 0 && self.prewarm_window_guard.is_some() {
                if !tray::enforce_transparent_hwnd(self.hwnd) {
                    eprintln!("ZenFile: failed to keep suspended shell transparent");
                }
            }
            // 隐藏的窗口不产生任何可见输出，只需要低频心跳；系统消息（再次启动
            // 的唤起广播）由 `wake_ui()` 立刻唤醒，不依赖这个节拍。
            let idle_ms = if self.prewarm_window_guard.is_none() {
                200
            } else if self.hot_ready_phase.is_ready() {
                300
            } else {
                16
            };
            ctx.request_repaint_after(Duration::from_millis(idle_ms));
        }

        // 再次启动 exe 时，新进程通过注册消息把「我要显示」转给这一份：
        // 窗口从 SW_HIDE 状态回到前台，停泊标记一起清掉。
        if self.hwnd != 0 && tray::take_show_all_request() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            let _ = tray::activate_hwnd(self.hwnd);
            self.suspended = false;
            self.last_activity = Instant::now();
        }

        // 最大化状态参与会话恢复。最大化时 winit 的 outer_rect 是整块屏幕，
        // 若照抄会把用户上次还原后的窗口位置 / 尺寸永久冲掉。
        let max_now = ctx.input(|i| i.viewport().maximized);
        if let Some(m) = max_now {
            if m != self.maximized { self.maximized = m; self.dirty = true; }
        }
        // Remember the outer window rect in egui points. `with_position` and
        // `with_inner_size` use the same unit, so the next launch restores the
        // user's placement instead of always opening at the default spot.
        if !self.maximized {
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                if r.width() > 200.0 && r.height() > 150.0 {
                    let cur = [r.min.x, r.min.y, r.width(), r.height()];
                    let changed = self.window_rect.map(|w| {
                        (0..4).any(|k| (w[k] - cur[k]).abs() > 1.5)
                    }).unwrap_or(true);
                    if changed { self.window_rect = Some(cur); self.dirty = true; }
                }
            }
        }

        // 标准后台常驻：Alt+F4 / 任务栏关闭 / 标题栏关闭按钮一律只是隐藏窗口，
        // 进程留着等下一次启动唤起；显式退出（菜单里的退出、--bench）走
        // `force_quit`，不受这里拦。
        if !self.force_quit && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }

        // Palette cross-fade: every colour in the UI moves together, so a
        // theme switch reads as one continuous motion rather than a blink.
        if let Some(from) = self.theme_from {
            let p = (self.theme_start.elapsed().as_secs_f32() / anim::SLOW).min(1.0);
            self.theme = Theme::lerp(from, self.theme_target, anim::ease(p));
            theme::apply_visuals(ctx, self.theme);
            if p >= 1.0 {
                self.theme = self.theme_target;
                self.theme_from = None;
                theme::apply_visuals(ctx, self.theme);
                tray::set_root_background(
                    (self.theme.list_bg.r(), self.theme.list_bg.g(), self.theme.list_bg.b()));
            }
        }

        let was_busy = self.ops.running();
        self.ops.tick();

        {
            let mut views: Vec<(&mut DirView, u64)> = Vec::new();
            collect_views(&mut self.tree, &mut views);
            self.enums.pump(&mut views);
        }
        fdiag.mark("enums_pump");
        // Bounded recursive search results land on the UI thread here.
        let mut hits: Vec<(u64, u64, Vec<Entry>)> = Vec::new();
        while let Ok(h) = self.search_rx.try_recv() { hits.push(h); }
        let latest = self.search_gen;
        if !hits.is_empty() {
            let mut views: Vec<(&mut DirView, u64)> = Vec::new();
            collect_views(&mut self.tree, &mut views);
            for (gen, tid, results) in hits {
                if gen != latest { continue; }
                for (v, id) in views.iter_mut() {
                    if *id == tid { v.set_recursive_results(results.clone()); }
                }
            }
            self.reindex_dirty();
        }
        self.reindex_dirty();
        fdiag.mark("reindex");
        // 枚举推进 / 结束之后才取列表的索引子项统计（不逐帧跨 FFI）。
        self.refresh_index_dir_stats();
        // A newly created item is selected and put straight into rename mode
        // with its whole name highlighted, once enumeration has finished.
        if let Some((wleaf, want)) = self.pending_rename.clone() {
            let mut ready = false;
            {
                let mut views: Vec<(&mut DirView, u64)> = Vec::new();
                collect_views(&mut self.tree, &mut views);
                for (v, _) in views.iter_mut() {
                    if v.complete && v.entries.iter().any(|e| e.path == want) {
                        v.selection.clear();
                        v.selection.insert(want.clone());
                        ready = true;
                    }
                }
            }
            if ready {
                let name = want.file_name()
                    .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.rename = Some((wleaf, 0, name, true));
                self.rename_path = Some(want);
                self.pending_rename = None;
            }
        }
        if !self.suspended {
            self.watch();
        }
        fdiag.mark("watch");
        if was_busy && !self.ops.running() { self.refresh_all(); }
        // 删除这类极短的后台任务可能在两帧之间就结束，单靠
        // was_busy 会漏掉刷新。独立标记保证至少刷新一次。
        if self.need_refresh {
            self.need_refresh_frames = self.need_refresh_frames.saturating_add(1);
            if self.ops.running() { self.need_refresh_seen = true; }
            if !self.ops.running()
                && (self.need_refresh_seen || self.need_refresh_frames > 4) {
                self.refresh_all();
                ctx.request_repaint();
                self.need_refresh = false;
                self.need_refresh_seen = false;
                self.need_refresh_frames = 0;
            }
        }

        let keys = self.collect_keys(ctx);
        let pending = std::mem::take(&mut self.actions);
        let mut batch = keys;
        batch.extend(pending);
        self.apply_actions(ctx, batch);

        // Escape and other keyboard reducers close the menu in this FIRST
        // batch, i.e. before `Draw` is built. Arm the fade HERE so the ghost
        // exists on the closing frame at alpha 1.0: no blank frame, then no
        // "fresh full-opacity menu" one frame later. `arm` is idempotent; the
        // later end-of-frame call is refused.
        if let Some((m, p)) = menu_before {
            if self.menu.is_none() && !self.menu_exit.active() {
                self.menu_exit.arm(m, p, now, self.menu_seq);
            }
        }

        if !self.address_editing {
            self.address = self.active_tab().map(|t| display_path(&t.path)).unwrap_or_default();
        }

        // The ONLY menu paint permit for this frame. It is `Some` during the
        // fade (alpha 1 -> 0) and permanently `None` once it is over, so the
        // UI is structurally unable to create any menu layer afterwards.
        let ghost = self.menu_exit.paint_ghost(now);

        // Material textures are refreshed once per frame (video publishes a
        // new frame at ~15 Hz). Only this frame's palette copy is tinted, so
        // the dark/light cross-fade keeps operating on `self.theme`.
        let mut backdrop_conf = BackdropConf {
            // mini 版不含菜单模糊与自定义背景：无论旧配置写了什么，这里一律清空。
            menu: if cfg!(feature = "mini") {
                Material::None
            } else {
                Material::from_u8(self.cfg.menu_material)
            },
            window: Material::from_u8(self.cfg.window_material),
            background: if cfg!(feature = "mini") { None } else { self.background.clone() },
            dim: self.cfg.background_dim,
            system_backdrop: false,
            menu_system_backdrop: false,
            menu_self_blur: false,
        };
        // --- 插件扩展点：背景图覆盖 ---
        if !self.plugin_registry
            .active_contributions(ExtensionPoint::BackgroundImage).is_empty() {
            if let Some(p) = self.plugin_registry
                .setting("zenfile.archive", "plugin_background") {
                if !p.trim().is_empty() {
                    let q = PathBuf::from(p.trim());
                    if q.is_file() { backdrop_conf.background = Some(q); }
                }
            }
        }
        self.backdrop.sync(ctx, &backdrop_conf);
        fdiag.mark("backdrop_sync");

        // --- 系统 DWM 背板（Acrylic / Mica） ---------------------------
        // WinUI 的 AcrylicBrush / MicaBrush 用的就是这层能力：DWM 把窗口
        // 背后的实时合成结果模糊后送到窗口背后，天然不含自己的窗口，
        // 不需要抓屏、壁纸或 framebuffer 回读。
        if self.hwnd == 0 {
            use raw_window_handle::HasWindowHandle as _;
            if let Ok(h) = frame.window_handle() {
                if let raw_window_handle::RawWindowHandle::Win32(w) = h.as_raw() {
                    self.hwnd = w.hwnd.get();
                }
            }
            if self.hwnd == 0 {
                let title = if self.hot_mode { crate::edition::HOT_TITLE.to_string() }
                            else if self.picker_mode { crate::edition::picker_title() }
                            else { crate::edition::PRODUCT.to_string() };
                self.hwnd = crate::sysbackdrop::find_hwnd_by_title(&title);
            }
            if self.hwnd == 0 {
                self.hwnd = crate::sysbackdrop::find_main_hwnd();
            }
        }
        // 命中测试必须尽早挂上：拖动 / 边缘缩放 / 双击最大化全部走
        // `DefWindowProc` 的模态循环，晚一帧挂载就会漏掉这一帧。窗口句柄
        // 可能在上面的分支之前就已经拿到，所以这里用独立的一次性开关，
        // 不能挂在「句柄为空」的分支里。
        if self.hwnd != 0 && !self.shell_hooks_ready {
            self.shell_hooks_ready = true;
            crate::hit::install(self.hwnd);
            if let Err(error) = crate::native_drag::install_drop_target(self.hwnd) {
                eprintln!("ZenFile: external drop target unavailable: {error}");
                crate::notify::push(format!("外部文件拖放不可用：{error}"), true);
            }
            if self.hot_mode && !tray::hide_shell_hwnd(self.hwnd) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
        let dark = self.theme.dark;
        // 系统 DWM 背板只在用户显式选「系统 DWM」时才尝试：Win10 的 glow
        // 交换链没有逐像素 alpha，`with_transparent` 会被 DWM 合成成纯黑
        // （用户实测主界面全黑）。默认走自研的「抓屏 + 模糊」实时路径。
        let want = if self.cfg.menu_backdrop == 1
            || backdrop_conf.window == Material::None {
            crate::sysbackdrop::Kind::None
        } else {
            crate::sysbackdrop::Kind::from_material(backdrop_conf.window)
        };
        let build = self.backdrop.caps().build;
        let blocked = crate::sysbackdrop::blocker(build);
        self.backdrop.set_system_blocker(blocked);
        let sig = (want, dark, blocked);
        // HWND 可能要到第二帧才拿到；没拿到时不要锁死失败状态。
        if self.hwnd != 0 && self.sys_backdrop != Some(sig) {
            self.sys_backdrop = Some(sig);
            self.sys_backdrop_ok =
                crate::sysbackdrop::apply(self.hwnd, want, build, dark);
            self.backdrop.set_system_active(
                self.sys_backdrop_ok && want != crate::sysbackdrop::Kind::None);
        } else if self.hwnd == 0 {
            self.sys_backdrop_ok = false;
        }
        // DWM 背板生效时客户区保持透明（themed 会把 chrome 一起透明化），
        // 实时模糊从窗口背后透出。菜单用纯主题色自绘，不受透明化影响。
        backdrop_conf.system_backdrop = self.sys_backdrop_ok
            && want != crate::sysbackdrop::Kind::None;
        backdrop_conf.menu_system_backdrop = self.sys_backdrop_ok
            && want != crate::sysbackdrop::Kind::None;
        backdrop_conf.menu_self_blur = !cfg!(feature = "mini") && self.cfg.menu_backdrop == 1;
        let _ = blocked;

        let mut draw_theme = self.backdrop.themed(self.theme, &backdrop_conf);
        // --- 插件扩展点：主题色覆盖 ---
        if !self.plugin_registry
            .active_contributions(ExtensionPoint::ThemeColor).is_empty() {
            if let Some(hex) = self.plugin_registry
                .setting("zenfile.archive", "plugin_accent") {
                if let Some(c) = parse_theme_color(&hex) {
                    draw_theme.accent = c;
                    draw_theme.row_selected = egui::Color32::from_rgba_unmultiplied(
                        (c.r() as u16 * 45 / 100) as u8,
                        (c.g() as u16 * 45 / 100) as u8,
                        (c.b() as u16 * 45 / 100) as u8, 255);
                }
            }
        }

        // --- 插件扩展点：UI 自定义（按页面语义色覆盖） ---
        {
            let page = self.tree.pane(self.active_leaf)
                .map(|p| p.tab().path.to_string_lossy().into_owned())
                .unwrap_or_default();
            let custom = zenfile_core::plugins::ui_customize_for(
                self.plugin_registry.active_contributions(ExtensionPoint::UiCustomize).into_iter(),
                &page);
            if let Some(hex) = custom.accent.as_deref() {
                if let Some(c) = parse_theme_color(hex) {
                    draw_theme.accent = c;
                    draw_theme.row_selected = egui::Color32::from_rgba_unmultiplied(
                        (c.r() as u16 * 45 / 100) as u8,
                        (c.g() as u16 * 45 / 100) as u8,
                        (c.b() as u16 * 45 / 100) as u8, 255);
                }
            }
            if let Some(hex) = custom.popup.as_deref() {
                if let Some(c) = parse_theme_color(hex) { draw_theme.popup = c; }
            }
        }

        // 在借用 self 的可变字段构造 Draw 之前先取好默认值，避免借用冲突。
        let reader_default_source =
            self.plugin_str("zenfile.reader", "default_view", "render") == "source";
        // Draw 会可变借用 self 的多个缓存字段，先取出索引快照避免借用冲突。
        let index_enabled_snapshot = self.index_plugin_enabled();
        let index_status_snapshot = self.index_status.clone();
        let index_mode_snapshot = self.index_mode;
        let index_available_snapshot = crate::loader::index_available();
        // 列表「大小」列的占用条：**每个标签各自当前目录**的子项统计。分屏时
        // 两栏是不同的目录，`Draw` 只拿到一张表的话另一栏会查到对面目录的名字
        // —— 名字撞上就画错位的霓虹条，撞不上就把有索引的文件画成「未收录」。
        // 所以这里按标签 id 铺一张小表（值里全是 `Arc` 克隆，原地重建零分配）。
        self.rebuild_index_pane_view();
        // 状态栏的「该目录条目过多、索引状态只覆盖前 N 项」提示（非阻塞）。
        // 返回值是「这一帧是否仍然截断」，`Draw` 拿它当淡入淡出的目标。
        let index_trunc_fresh = self.poll_index_trunc_note();
        // 往下到 `Draw` 之间还有一堆 `&mut self` 的轮询，长期借着
        // `&self.index_pane_view` / `&self.index_trunc_note` 会打架，所以
        // `mem::take` 把这两样搬到栈上再借；块尾原样放回（只搬指针，不分配）。
        let index_pane_owned: HashMap<u64, IndexPaneStats> =
            std::mem::take(&mut self.index_pane_view);
        let index_pane_snapshot: &HashMap<u64, IndexPaneStats> = &index_pane_owned;
        let index_trunc_note_owned = std::mem::take(&mut self.index_trunc_note);
        // 索引页两个后台会话的只读快照（清空进行中 / 等待选择器 / 页内提示）。
        // 在这里取好，避免构造 Draw 时和 `self` 的可变借用打架。
        let index_ops_snapshot = self.index_ops_snapshot();
        // 打开方式 / 自定义背景两处选择器的只读快照（等待中 + 页内提示），
        // 同样在这里取好，避免构造 Draw 时和 `self` 的可变借用打架。
        let pick_ui_snapshot = self.ui_picks_snapshot();
        // 回收站快照：只在 generation 变化时重建 DirView。此前每 400 ms
        // 无条件克隆 359 条 Entry + reindex，是常驻内存持续上涨的主因。
        let rgen = crate::recycle::generation();
        if rgen != self.recycle_gen {
            self.recycle_gen = rgen;
            let mut leaves: Vec<u64> = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            for leaf in leaves {
                if self.tree.pane(leaf).map(|p| is_recycle(&p.tab().path))
                    .unwrap_or(false) {
                    self.apply_recycle_snapshot(leaf);
                }
            }
        }
        // 只有真的停在回收站页时才轮询；否则关闭索引后仍会每隔几秒把整个
        // 回收站枚举 + 读元数据一遍，白占 CPU 和内存。
        if self.last_recycle_poll.elapsed() >= Duration::from_millis(1500) {
            self.last_recycle_poll = Instant::now();
            let mut leaves: Vec<u64> = Vec::new();
            self.tree.leaf_ids(&mut leaves);
            if leaves.iter().any(|leaf| self.tree.pane(*leaf)
                .map(|p| is_recycle(&p.tab().path)).unwrap_or(false)) {
                crate::recycle::refresh(false);
            }
        }
        // UAC 提权新建的结果要在 Draw 之前并入，保证文件一出现就进入重命名。
        self.poll_new_jobs(ctx);
        // Independent-window snapshots are taken BEFORE Draw borrows &mut
        // fields. TreeMap roots are Arcs, so this is O(windows), not O(nodes).
        let format_snapshot = self.format_dialog.as_mut().map(take_format_view);
        self.poll_space_cache();
        let space_snapshot = space_views(&self.space_windows, &self.space_cache);
        if format_snapshot.as_ref().is_some_and(|v| v.running)
            || space_snapshot.iter().any(|v| !v.progress.done) {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
        let (ui_actions, exit_request) = {
            // Shell 动词的 InvokeCommand 需要主窗口 HWND 作为 owner。
            self.shell_menu.set_hwnd(self.hwnd);
            handle_preview_input(self, ctx);
            let mut d = Draw {
                ctx,
                theme: draw_theme,
                base_theme: self.theme,
                backdrop: &self.backdrop,
                backdrop_conf: backdrop_conf.clone(),
                icons: &mut self.icons,
                mono_icons: &mut self.mono_icons,
                previews: &mut self.previews,
                thumbs: &mut self.thumbs,
                prop_thumbs: &mut self.prop_thumbs,
                preview: &mut self.preview,
                preview_capture: self.preview_capture,
                inject_scan: &self.inject_scan,
                leaf_count: self.tree.leaf_count(),
                pane_anim_salt: 0,
                pane_cells: Vec::new(),
                inject_labels: &self.inject_labels,
                hover_preview: None,
                menu: self.menu,
                menu_rect: self.menu_rect,
                picker_rect: self.picker_rect,
                // Pure snapshot: the UI paints exactly what App published and
                // can only REQUEST a new fade, never create one itself.
                menu_exit: ghost.map(|(m, p, _)| (m, p)),
                menu_exit_alpha: ghost.map(|(_, _, a)| a).unwrap_or(0.0),
                menu_exit_request: None,
                ghost: false,
                menu_layer: false,
                // 只有「菜单仍然打开」的这一帧才挡住底层 raw-input，避免
                // 关闭菜单的那一次 release 穿透到下面的行。淡出中的 ghost 是
                // inert 的，不会响应点击；若在淡出的 200ms 里继续挡，用户
                // 「关掉菜单立刻点别处」就得点两次（用户反馈的卡顿感）。
                clicks_blocked: self.open_with.is_some() || self.cloud_ui.dialog.is_some()
                    || cloud_logout_blocks_clicks(&self.cloud_ui)
                    || self.confirm.is_some() || self.verify.is_some() || self.picker.is_some()
                    || self.new_menu_editor.is_some()
                    || self.menu.is_some(),
                input_override: None,
                menu_origin: egui::Pos2::ZERO,
                submenu: self.submenu,
                submenu_rect: self.submenu_rect,
                submenu_pinned: self.submenu_pinned,
                submenu_request: None,
                submenu_close: false,
                shell_menu: &mut self.shell_menu,
                new_menu: &self.new_menu,
                default_new: self.default_new.clone(),
                new_menu_editor: self.new_menu_editor.as_mut(),
                address: std::mem::take(&mut self.address),
                address_editing: self.address_editing,
                search: std::mem::take(&mut self.search),
                index_mode: index_mode_snapshot,
                index_status: index_status_snapshot,
                index_available: index_available_snapshot,
                index_enabled: index_enabled_snapshot,
                // 标签 id → 该标签当前目录的子项索引统计（大小列的霓虹占用条 /
                // 扫光动画用）。**必须按栏位取**：分屏时两栏是不同目录。
                // 缺数据的标签给空表 + missing=2，列表退回旧的纯文件大小条画法。
                index_by_tab: index_pane_snapshot,
                // 状态栏的「目录条目被插件截断」提示（截断后仍保留一会儿，
                // 让状态栏能把这句话淡出）。
                index_trunc_note: index_trunc_note_owned.as_str(),
                index_trunc_fresh,
                index_ops: index_ops_snapshot,
                pick_ui: pick_ui_snapshot,
                cfg: self.cfg,
                dir_columns: &self.dir_columns,
                active_columns: self.cfg.columns,
                active_leaf: self.active_leaf,
                clipboard: &self.clipboard,
                ops: &self.ops,
                nav: &self.nav,
                rename: self.rename.clone(),
                rename_path: self.rename_path.clone(),
                rename_error: self.rename_error.clone(),
                staging: &self.staging,
                favorites: &self.favorites,
                stage_panel_open: self.stage_panel_open,
                actions: Vec::new(),
                maximized: self.maximized,
                settings_section: self.settings_section,
                plugin_subpage: self.plugin_subpage,
                plugin_detail: self.plugin_detail.clone(),
                recovery: &self.recovery,
                archive_flat: self.archive_flat,
                show_system: self.show_system,
                max_concurrency: self.max_concurrency,
                copy_policy: self.copy_policy,
                copy_threads: self.copy_threads,
                thread_limit: crate::ops::effective_thread_limit(self.max_concurrency),
                crumb_dropdowns: Vec::new(),
                shortcuts: &self.shortcuts,
                shortcut_capture: self.shortcut_capture,
                shortcut_error: self.shortcut_error.as_str(),
                search_panel: self.search_panel,
                startup_mode: self.startup_mode,
                        properties: {
                    let cv = self.compact_scan.lock().ok().and_then(|g| g.clone());
                    let cp = self.compact_progress.lock().ok()
                        .map(|g| g.clone()).unwrap_or_default();
                    self.properties.values().map(|st| PropertiesView {
                        path: st.path.clone(),
                        instance_id: st.instance_id,
                        is_dir: st.is_dir,
                        stat: st.result.lock().ok().and_then(|g| g.clone()),
                        readonly: st.readonly,
                        hidden: st.hidden,
                        draft_readonly: st.draft.0,
                        draft_hidden: st.draft.1,
                        tab: st.tab,
                        pos: st.pos,
                        page_gen: st.page_gen,
                        status: st.status.clone(),
                        holders: st.holders.lock().ok().and_then(|g| g.clone()),
                        hash: st.hash.as_ref().map(|j| j.snapshot())
                            .unwrap_or_else(|| st.hash_preset.clone()
                                .unwrap_or(HashView::Idle)),
                        hash_stale: st.hash_stale
                            && !matches!(st.hash.as_ref().map(|j| j.snapshot())
                                .unwrap_or(HashView::Idle), HashView::Done { .. }),
                        is_drive: st.is_drive,
                        compact: CompactView {
                            open: st.compact_open,
                            gen: st.compact_gen,
                            fmt: st.compact_fmt,
                            auto: st.compact_auto,
                            efficient: st.compact_efficient,
                            skip_on: st.compact_skip_on,
                            skip: st.compact_skip.clone(),
                            snapshot: cv.clone(),
                            progress: cp.clone(),
                        },
                    }).collect()
                },
                format_view: format_snapshot,
                space: space_snapshot,
                operations_open: self.operations_open,
                ops_pos: self.operations_pos,
                picker_mode: self.picker_mode,
                open_with: self.open_with.clone(),
                cloud_ui: &mut self.cloud_ui,
                cloud_accounts: &self.cloud_accounts,
                confirm: self.confirm,
                verify: &mut self.verify,
                picker: self.picker.clone(),
                shell_mask: self.shell_mask,
                shell_assoc: self.shell_assoc,
                pick_cfg: crate::pickagent::load_config_cached(),
                shell_icons: self.shell_icons,
                shell_applied: self.shell_applied,
                shell_feedback: self.shell_feedback.clone(),
                folder_open_mode: self.cfg.folder_open_mode,
                shell_pending: self.shell_pending,
                reader_doc: self.reader_doc.clone(),
                reader_view: if self.reader_view == 255 {
                    if reader_default_source { 1 } else { 0 }
                } else { self.reader_view.min(1) },
                reader_font: self.reader_font,
                reader_enc: self.reader_enc.clone(),
                reader_enc_list: self.reader_enc_list.clone(),
                reader_edit: &mut self.reader_edit,
                reader_image_picker: self.reader_image_picker,
                reader_tab: self.reader_tab,
                reader_inline: &mut self.reader_inline,
                reader_export_status: self.reader_export_status.clone(),
                reader_images: &mut self.reader_images,
                plugin_uninstalled: self.plugin_uninstalled.iter().cloned().collect(),
                hidden_op_windows: self.hidden_op_windows.clone(),
                ask_restore: self.ask_restore.as_ref()
                    .map(|v| v.iter().map(|p| p.to_string_lossy().into_owned()).collect())
                    .unwrap_or_default(),
                press: &mut self.press,
                fallback_split_target: None,
                plugins: &self.plugin_registry,
                ai: &mut self.ai,
                hwnd: self.hwnd,
                archive_status: self.archive_status.clone(),
                marquee_active: false,
                focus_search: self.focus_search,
                focus_address: self.focus_address,
                menu_alpha: 1.0,
                inert: false,
                menu_seq: self.menu_seq,
                sub_seq: self.sub_seq,
                menu_cfg: self.menu_cfg.clone(),
            };
            // Persist a freshly computed digest into the cache so re-opening
            // the same unchanged file skips the (multi-gigabyte) recompute.
            // Only mark the cache dirty (and save) when an entry is genuinely
            // new or changed, so an already-Done card does not rewrite disk
            // every frame.
            let mut cache_dirty = false;
            for pv in &d.properties {
                if let HashView::Done { md5, sha1, sha256 } = &pv.hash {
                    if !pv.is_dir {
                        if let Some((size, mtime)) = hash_size_mtime(&pv.path) {
                            if let Ok(mut g) = self.hash_cache.lock() {
                                let changed = match g.get(&pv.path) {
                                    Some(e) => e.size != size || e.mtime != mtime
                                        || e.md5 != *md5 || e.sha1 != *sha1
                                        || e.sha256 != *sha256,
                                    None => true,
                                };
                                if changed {
                                    g.insert(pv.path.clone(), HashCacheEntry {
                                        size, mtime, md5: md5.clone(),
                                        sha1: sha1.clone(), sha256: sha256.clone() });
                                    cache_dirty = true;
                                }
                            }
                        }
                    }
                }
            }
            if cache_dirty { save_hash_cache(&self.hash_cache); }
            ui::draw_all(&mut d, &mut self.tree, &self.live_blur);
            // 预览层永远最后画：悬停浮层 → 遮罩层，都盖在菜单与列表之上。
            ui::draw_preview_layers(&mut d);
            ui::draw_dialog_bar(&mut d);
            fdiag.mark("draw_all");
            self.address = std::mem::take(&mut d.address);
            self.address_editing = d.address_editing;
            self.search = std::mem::take(&mut d.search);
            self.menu = d.menu;
            self.menu_rect = d.menu_rect;
            self.picker_rect = d.picker_rect;
            self.submenu = d.submenu;
            self.submenu_rect = d.submenu_rect;
            self.submenu_pinned = d.submenu_pinned;
            // A dismissal detected during draw is stamped here. The closing
            // frame already painted the LIVE menu at alpha 1.0, so the ghost
            // stream that starts next frame continues seamlessly. Idempotent:
            // `arm` refuses if a fade is already running or just expired.
            let exit_request = d.menu_exit_request.take();

            // Popup generation tokens are owned by the UI layer: it bumps them
            // on the very frame a menu/submenu opens, so entrances start at 0.
            self.menu_seq = d.menu_seq;
            self.sub_seq = d.sub_seq;

            self.rename = d.rename.take();
            self.rename_path = d.rename_path.take();
            self.maximized = d.maximized;
            self.settings_section = d.settings_section;
            self.focus_search = false;
            self.focus_address = false;
            let actions = std::mem::take(&mut d.actions);
            drop(d);
            // 把整份「标签 → 索引快照」放回字段：`mem::take` 只是搬指针，
            // 下一帧 `rebuild_index_pane_view` 继续复用这份容量（逐帧零分配）。
            self.index_pane_view = index_pane_owned;
            self.index_trunc_note = index_trunc_note_owned;
            (actions, exit_request)
        };
            // 编辑态只活在「新建」菜单打开期间：菜单一关（点外部 / 点了某一项 /
            // 切换菜单），就把编辑结果收下并退出编辑态，否则下次打开会直接
            // 停在编辑界面上。
            if self.new_menu_editor.is_some() {
                let is_new_menu = |m: &MenuState| matches!(
                    m, Some((MenuId::NewItem, _)) | Some((MenuId::SubNew, _)));
                if !is_new_menu(&self.menu) && !is_new_menu(&self.submenu) {
                    if let Some(ed) = self.new_menu_editor.take() {
                        self.new_menu = ed.items;
                    }
                    self.dirty = true;
                }
            }
        self.apply_actions(ctx, ui_actions);
        // 实时保存：编辑缓冲在停止输入 400ms 后由这里统一落盘。
        self.flush_reader_edit(ctx, false);
        self.poll_compact_finish();
        self.poll_cloud_jobs(ctx);
        self.ensure_cloud_accounts_loaded(ctx);
        self.poll_cloud_accounts(ctx);
        self.poll_cloud_login(ctx);
        self.poll_cloud_session_jobs(ctx);
        self.poll_device_jobs(ctx);

        // Every path that closes a menu (reducer, item click, outside click,
        // Escape) converges here. Arming is idempotent AND generation-keyed:
        // a duplicate/stale edge in the same open->close cycle is refused,
        // while a genuine re-open (new `menu_seq`) still gets its own fade.
        // For UI-detected closes the closing frame was already painted as the
        // live menu; the ghost stream starts next frame at ~1.0 and descends
        // monotonically, followed by a short burst of clean frames.
        if self.menu.is_some() {
            self.menu_exit.cancel();
        } else {
            if let Some((m, p, at)) = exit_request {
                self.menu_exit.arm(m, p, at, self.menu_seq);
            }
            if let Some((m, p)) = menu_before {
                self.menu_exit.arm(m, p, now, self.menu_seq);
            }
        }
        menu_trace::frame_end(menu_before, self.menu, self.menu_exit.epoch(),
                             self.menu_exit.alpha(now), self.menu_exit.refused());
        if self.menu_exit.active() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Actions (Paste / Delete / MoveTo / CopyTo) submit jobs here, not in
        // the tick above. Detect the idle -> busy rising edge AFTER the reducer
        // so the self-drawn transfer window takes over on that exact frame.
        let busy_now = self.ops.is_busy();
        // 新提交必须开窗口：秒删的 worker 可能在下一帧之前就结束，
        // 只靠 is_busy 的上升沿会整个漏掉这次操作。
        if self.ops.take_just_submitted() || (busy_now && !self.seen_busy) {
            self.operations_open = true;
            self.operations_pos = child_viewport_pos(ctx, theme::OP_W, theme::OP_H_BAR, 56.0, 44.0);
        }
        self.seen_busy = busy_now;

        // Search is a live, bounded index filter - never a full re-enumeration.
        if let Some(t) = self.active_tab() {
            if t.view.filter != self.search {
                let text = self.search.clone();
                self.apply_one(ctx, Action::SetFilter { leaf: self.active_leaf, text });
                self.reindex_dirty();
            }
        }

        self.maybe_save();
        self.tick_index(ctx);

        if !self.suspended {
            crate::loader::media_tick();
        }
        let ops_live = self.ops.is_busy();
        let busy = ops_live || self.enums.has_active();
        if trim_due(
            self.suspended,
            busy,
            self.last_activity.elapsed(),
            self.last_trim.elapsed(),
        ) {
            self.last_trim = Instant::now();
            let _ = crate::loader::trim_working_set();
        }
        // A held pointer or an active marquee must repaint every frame; the
        // 300 ms idle heartbeat otherwise makes the rubber band lag the mouse.
        // A live drag that has LEFT the window must also keep repainting: winit
        // stops delivering CursorMoved at the boundary, so without this the
        // OLE handoff never gets a frame and files/tabs cannot be dragged out.
        let drag_live = self.press.file_drag.as_ref().map(|f| f.active).unwrap_or(false)
            || self.press.tab_drag.is_some();
        let gesture = self.press.marquee.map(|m| m.active).unwrap_or(false)
            || drag_live
            || ctx.input(|i| i.pointer.primary_down() || i.pointer.secondary_down());
        if gesture {
            ctx.request_repaint();
        } else {
            // Input must feel immediate. A 300 ms idle heartbeat made Esc and
            // shortcuts land up to a third of a second late; popups and any
            // in-flight animation now run at frame rate, plain idle stays low.
            // AI 面板开着但静止时不该把整壳拖在 60fps：只有开合动画、
            // 等回复、消息入场才走 20ms 心跳。
            let ai_anim = self.ai.open
                && crate::ai::animating(&self.ai, crate::ai::progress(&self.ai));
            let popup = self.menu.is_some() || self.submenu.is_some()
                || self.theme_from.is_some() || ai_anim;
            // While hidden to tray there is no OS-driven redraw, so a 500 ms
            // heartbeat made a tray right-click take half a second (or more,
            // once the popup's warm-up frames were counted) to appear. Keep a
            // modest tick so queued tray events are consumed promptly even if
            // the cross-thread repaint request is coalesced away.
            // 悬停高亮、工具提示、行浮起都是**每帧**在 egui 里重算的：窗口
            // 不聚焦时原来的 200ms 心跳会让指针移上去像「完全没反应」。
            // Windows 的标准行为是后台窗口的悬停照样生效，所以失焦状态下
            // 只要指针压在窗口上就按帧跑；指针不在窗口上仍走长心跳，不白烧 CPU。
            let unfocused = !crate::tray::is_foreground();
            let hovered = unfocused && crate::tray::pointer_over_root();
            // A running transfer only needs a few progress samples per second.
            // Repainting the whole shell (and every child viewport) at 60 fps
            // made the operation window compete with its own worker for CPU.
            // 菜单/弹层开着时**不要**每帧心跳：菜单的入场动画、hover 高亮、
            // 子菜单淡入都由 `anim::*` 的 busy 自己请求 16ms 重绘（见
            // `anim::with`），指针移动又由 winit 输入事件驱动。旧的 `popup => 20ms`
            // 是重复保险，结果菜单一开就一直 50fps 空转（实测静置 4 秒烧
            // 2.06 秒 CPU ≈ 单核 50%）。降到和普通前台一样的 90ms 低频心跳，
            // 动画期间仍由 anim 自驱 16ms，视觉无差别，静止后立即省电。
            // 最大化时外沿留给系统会把窗口拖成还原态；菜单/弹层打开时那 5px
            // 属于菜单的命中区。两种情况都关掉，让窗口过程回到默认 HTCLIENT。
            // 拖动期间**不降帧**：满帧绘制是流畅的前提。过去为了让同步
            // SetWindowPos 快点生效，这里把重绘压到 20fps，跟手数字好看了但
            // 画面明显发卡。现在改尺寸走 SWP_ASYNCWINDOWPOS（只投队列立即
            // 返回），消息泵不再被阻塞，两者可以同时成立。
            // 热备用与隐藏待机的窗口屏幕上什么都没有：静置时只需要低频心跳。
            // 过去 `hot_mode => 16ms` 让一个隐藏进程长期烧掉整整一个核（实测
            // 静置 5 秒耗 4.77 秒 CPU），而切换命令本来就由 command watcher 命中
            // 时主动 request_repaint，不靠满帧空转来收事件。
            let hot_idle = if self.hot_ready_phase.is_ready() { 300 } else { 16 };
            // 文件操作期间按显示刷新节奏连续重绘：进度百分比、曲线末端和
            // 时间窗压缩都必须逐帧推进，不能 90ms 一跳。代价是传输期间整壳
            // 满帧绘制，这是用户为「持续更新」明确接受的取舍。
            let idle = if self.hot_mode { hot_idle }
                       else if self.suspended { 200 }
                       else if ops_live { 16 }
                       else if busy { if unfocused { 120 } else { 90 } }
                       else if popup { 90 }
                       else if hovered { 16 }
                       else if unfocused { 200 } else { 90 };
            ctx.request_repaint_after(Duration::from_millis(idle));
        }
        fdiag.end("tail");
        if self.hot_mode {
            let ready_before = self.hot_ready_phase;
            self.hot_ready_phase.on_frame_submitted();
            hot_trace("hot_frame_submitted", || format!("from={ready_before:?} to={:?}", self.hot_ready_phase));
            if !self.hot_ready_phase.is_ready() {
                // Let the next update observe that this first frame reached
                // present before the ready file becomes visible to other processes.
                ctx.request_repaint();
            }
        }
        // 首帧绘制完成：本帧的绘制命令已全部提交（present 在 update 返回后
        // 立即发生），这是启动链路上最后一个可打点的位置。只打一次。
        // `--bench` 时落盘后再等 1 秒让窗口稳定，然后自行退出，不留残进程。
        {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                crate::bench::mark("first_frame");
                if crate::bench::enabled() {
                    let p = std::env::temp_dir().join("zenfile-bench-startup.json");
                    let _ = crate::bench::dump_to(&p);
                }
                if crate::BENCH_MODE.load(Ordering::Relaxed) {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(1000));
                        std::process::exit(0);
                    });
                } else if !self.hot_mode {
                    // 首帧已经提交：此刻才让窗口出现在屏幕上（启动时窗口不可见，
                    // 由系统在收到这一帧之后再合成，不存在纯色占位阶段）。
                    if !self.suspended {
                        tray::activate_hwnd(self.hwnd);
                    }
                }
            });
        }

        // The first update only arms the deadline. Later updates may run the
        // work, so the frame that submitted the first present is never blocked
        // by registry reconciliation or index initialization.
        if self.startup_tasks_pending {
            if self.startup_tasks_at.is_none() {
                self.startup_tasks_at = Some(Instant::now() + Duration::from_millis(100));
                ctx.request_repaint_after(Duration::from_millis(100));
            } else if startup_tasks_due(
                self.startup_tasks_pending,
                self.startup_tasks_at,
                Instant::now(),
            ) {
                self.startup_tasks_pending = false;
                self.startup_tasks_at = None;
                self.reconcile_shell_integration();
                self.init_index_plugin();
            }
        }
    }

    /// 退出时窗口已经消失，这里只负责把已经排队的最终快照等完（有上限）。
    /// 不再重新生成快照：`begin_exit` 已经在同一帧排好队，重复排队会取消
    /// 正在写的那一次，反而丢掉状态。
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.hot_mode {
            crate::hotwindow::clear_ready(std::process::id());
            return;
        }
        let Some(mut ticket) = self.exit_ticket.take() else { return };
        let deadline = Instant::now() + EXIT_SAVE_WAIT;
        match wait_for_state_save(&mut ticket.receiver, deadline) {
            Some(Ok(())) => {}
            Some(Err(error)) => eprintln!("[ZenFile] failed to save final state: {error}"),
            None => ticket.cancel(),
        }
    }
}

// ---------------------------------------------------------------------------

fn collect_views<'a>(node: &'a mut Node, out: &mut Vec<(&'a mut DirView, u64)>) {
    match node {
        Node::Leaf(p) => {
            for t in &mut p.tabs { out.push((&mut t.view, t.id)); }
        }
        Node::Split { a, b, .. } => { collect_views(a, out); collect_views(b, out); }
    }
}

fn for_each_view(node: &mut Node, f: &mut dyn FnMut(&mut DirView)) {
    match node {
        Node::Leaf(p) => for t in &mut p.tabs { f(&mut t.view); },
        Node::Split { a, b, .. } => { for_each_view(a, f); for_each_view(b, f); }
    }
}

fn for_each_tab<F: FnMut(&Tab)>(node: &Node, f: &mut F) {
    match node {
        Node::Leaf(p) => for t in &p.tabs { f(t); },
        Node::Split { a, b, .. } => { for_each_tab(a, f); for_each_tab(b, f); }
    }
}

fn collect_tab_ids(node: &Node, out: &mut Vec<(u64, usize)>) {
    match node {
        Node::Leaf(p) => for (i, _) in p.tabs.iter().enumerate() { out.push((p.id, i)); },
        Node::Split { a, b, .. } => { collect_tab_ids(a, out); collect_tab_ids(b, out); }
    }
}

fn collect_paths(node: &Node, out: &mut Vec<(u64, PathBuf, u64, bool)>) {
    match node {
        Node::Leaf(p) => for t in &p.tabs {
            out.push((t.id, t.path.clone(), t.view.generation, t.view.complete));
        },
        Node::Split { a, b, .. } => { collect_paths(a, out); collect_paths(b, out); }
    }
}

fn find_tab(node: &Node, tab_id: u64) -> Option<(u64, usize)> {
    match node {
        Node::Leaf(p) => p.tabs.iter().position(|t| t.id == tab_id).map(|i| (p.id, i)),
        Node::Split { a, b, .. } => find_tab(a, tab_id).or_else(|| find_tab(b, tab_id)),
    }
}

/// 编辑器右键「插入时间戳」的本地时间文本。
pub fn reader_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn display_path(path: &std::path::Path) -> String {
    if is_this_pc(path) { return "此电脑".into(); }
    if is_network(path) { return "网络".into(); }
    if is_settings(path) { return "设置".into(); }
    if is_tasks(path) { return "任务管理器".into(); }
    if is_recycle(path) { return "回收站".into(); }
    if let Some(src) = reader_source(path) {
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "文档".into());
        return format!("{name} [阅读器]");
    }
    if let Some((src, inner)) = archive_source(path) {
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "压缩包".into());
        return if inner.is_empty() { format!("{name} [压缩包]") }
               else { format!("{name}:/{inner}") };
    }
    if let Some((name, _, inner)) = device_source(path) {
        return if inner.is_empty() { format!("{name} [便携设备]") }
               else { format!("{name}:/{inner}") };
    }
    path.to_string_lossy().into_owned()
}

fn sanitize_cloud_account(account: &str) -> String {
    account
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn nav_entries() -> Vec<(crate::coloricons::ColorIcon, String, PathBuf)> {
    use crate::coloricons::ColorIcon as C;
    let home = home_path();
    let mut v = vec![
        (C::Home, "主页".into(), home.clone()),
        (C::Image, "图库".into(), home.join("Pictures")),
    ];
    for (icon, label, sub) in [
        (C::Desktop, "桌面", "Desktop"),
        (C::Downloads, "下载", "Downloads"),
        (C::Document, "文档", "Documents"),
        (C::Image, "图片", "Pictures"),
        (C::Audio, "音乐", "Music"),
        (C::Video, "视频", "Videos"),
    ] {
        let p = home.join(sub);
        if p.is_dir() { v.push((icon, label.into(), p)); }
    }
    // "This PC" is synthesized by the navigation renderer immediately before
    // its first child. Keeping Cloud here makes the visible order This PC →
    // Cloud → drives without duplicating the parent node in `nav_entries`.
    v.push((C::Cloud, "云盘".into(), cloud_root()));
    for letter in b'A'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", letter as char));
        if p.is_dir() {
            // Volume label + device class, never a blanket "本地磁盘".
            let icon = crate::devices::classify(&p).icon();
            let name = zenfile_core::model::drive_display_name(&p);
            v.push((icon, name, p));
        }
    }
    let tasks = tasks_path();
    v.push((C::for_path(&tasks), "任务管理器".into(), tasks));
    let recycle = recycle_path();
    v.push((C::for_path(&recycle), "回收站".into(), recycle));
    v.push((C::Network, "网络".into(), network_path()));
    v
}

#[cfg(test)]
mod picker_tests {
    use super::*;

    #[test]
    fn root_listing_exposes_drives_and_user_folders() {
        let (v, err) = picker_listing(Path::new(""), true);
        assert!(err.is_none());
        assert!(v.iter().any(|e| e.is_drive), "at least one drive must be listed");
        assert!(v.iter().all(|e| e.is_dir));
        assert!(v.iter().any(|e| e.name == "桌面" || e.name == "文档"));
    }

    #[test]
    fn checksum_filter_keeps_only_manifest_files_and_sorts_dirs_first() {
        let dir = std::env::temp_dir().join("zf-picker-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("子目录")).unwrap();
        for n in ["a.iso", "b.sha256", "c.md5", "d.txt", "e.bin"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let (filtered, err) = picker_listing(&dir, true);
        assert!(err.is_none());
        assert_eq!(filtered.first().map(|e| e.name.as_str()), Some("子目录"));
        assert!(filtered.iter().any(|e| e.name == "b.sha256"));
        assert!(filtered.iter().any(|e| e.name == "c.md5"));
        assert!(filtered.iter().any(|e| e.name == "d.txt"));
        assert!(!filtered.iter().any(|e| e.name == "a.iso"));
        assert!(!filtered.iter().any(|e| e.name == "e.bin"));

        let (all, _) = picker_listing(&dir, false);
        assert!(all.iter().any(|e| e.name == "a.iso"));
        assert!(all.iter().any(|e| e.name == "e.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn breadcrumbs_start_at_this_pc_and_grow_with_depth() {
        assert_eq!(picker_crumbs(Path::new("")),
                   vec![("此电脑".to_owned(), PathBuf::new())]);
        let nested = PathBuf::from(r"C:\Users\Administrator\Documents");
        let c = picker_crumbs(&nested);
        assert_eq!(c.first().unwrap().0, "此电脑");
        assert!(c.len() >= 2);
        assert_eq!(c.last().unwrap().1, nested);
        assert_eq!(c.last().unwrap().0, "Documents");
    }

    #[test]
    fn unreadable_directory_reports_an_error_instead_of_panicking() {
        let missing = std::env::temp_dir().join("zf-picker-no-such-dir-xyz");
        let _ = std::fs::remove_dir_all(&missing);
        let (v, err) = picker_listing(&missing, true);
        assert!(v.is_empty());
        assert!(err.is_some());
    }
}

#[cfg(test)]
mod rename_click_setting_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn rename_click_defaults_follow_windows_double_click_time() {
        let expected = system_double_click_ms();
        assert_eq!(UiConfig::default().rename_click_ms, expected);
        assert_eq!(fresh_persisted().rename_click_ms, expected);
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        assert_eq!(persisted.rename_click_ms, expected);
    }

    #[test]
    fn rename_click_setting_round_trips_and_clamps() {
        let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
        value["rename_click_ms"] = serde_json::Value::from(777);
        let persisted: Persisted = serde_json::from_value(value).unwrap();
        assert_eq!(persisted.rename_click_ms, 777);
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["rename_click_ms"], 777);

        assert_eq!(clamp_rename_click_ms(50), 200);
        assert_eq!(clamp_rename_click_ms(2000), 2000);
        assert_eq!(clamp_rename_click_ms(5000), 2000);
    }
}

#[cfg(test)]
mod up_navigation_settings_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn missing_up_navigation_settings_default_to_enabled() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["restore_up_scroll"], true);
        assert_eq!(saved["restore_up_selection"], true);
    }

    #[test]
    fn startup_fallback_enables_up_navigation_settings() {
        let persisted = fresh_persisted();
        assert!(persisted.restore_up_scroll);
        assert!(persisted.restore_up_selection);
    }

    #[test]
    fn up_navigation_settings_round_trip_independently() {
        for (scroll, selection) in [(false, true), (true, false), (false, false)] {
            let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
            value["restore_up_scroll"] = serde_json::Value::Bool(scroll);
            value["restore_up_selection"] = serde_json::Value::Bool(selection);
            let persisted: Persisted = serde_json::from_value(value).unwrap();
            let saved = serde_json::to_value(persisted).unwrap();
            assert_eq!(saved["restore_up_scroll"], scroll);
            assert_eq!(saved["restore_up_selection"], selection);
        }
    }
}

#[cfg(test)]
mod special_file_visual_settings_tests {
    use super::*;

    const LEGACY_STATE: &str = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    #[test]
    fn special_file_visual_settings_default_to_enabled() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let saved = serde_json::to_value(persisted).unwrap();
        assert_eq!(saved["visual_hidden"], true);
        assert_eq!(saved["visual_system"], true);
        assert_eq!(saved["visual_ntfs"], true);
        assert!(fresh_persisted().visual_hidden);
        assert!(fresh_persisted().visual_system);
        assert!(fresh_persisted().visual_ntfs);
        assert!(UiConfig::default().visual_hidden);
        assert!(UiConfig::default().visual_system);
        assert!(UiConfig::default().visual_ntfs);
    }

    #[test]
    fn special_file_visual_settings_round_trip_independently() {
        for (hidden, system, ntfs) in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let mut value = serde_json::from_str::<serde_json::Value>(LEGACY_STATE).unwrap();
            value["visual_hidden"] = serde_json::Value::Bool(hidden);
            value["visual_system"] = serde_json::Value::Bool(system);
            value["visual_ntfs"] = serde_json::Value::Bool(ntfs);
            let persisted: Persisted = serde_json::from_value(value).unwrap();
            let saved = serde_json::to_value(persisted).unwrap();
            assert_eq!(saved["visual_hidden"], hidden);
            assert_eq!(saved["visual_system"], system);
            assert_eq!(saved["visual_ntfs"], ntfs);
        }
    }
}

#[cfg(test)]
mod icon_source_tests {
    use super::*;
    use crate::coloricons::ColorIcon;

    #[test]
    fn navigation_recycle_entry_uses_the_recycle_glyph() {
        let rp = recycle_path();
        let entry = nav_entries().into_iter()
            .find(|(_, label, path)| label == "回收站" && *path == rp)
            .expect("navigation must expose the recycle bin");
        assert_eq!(entry.0, ColorIcon::for_path(&rp));
        assert_eq!(entry.0, ColorIcon::Format(crate::format_icons::RECYCLE));
        assert_ne!(entry.0, ColorIcon::Disc);
    }

    #[test]
    fn navigation_cloud_entry_uses_cloud_glyph_and_root() {
        let entry = nav_entries().into_iter()
            .find(|(_, label, path)| label == "云盘" && *path == cloud_root())
            .expect("navigation must expose the cloud root");
        assert_eq!(entry.0, ColorIcon::Cloud);
    }
}

#[cfg(test)]
mod new_menu_state_tests {
    use super::*;

    /// 「新建」菜单条目必须能原样往返 state.json：顺序、自定义名、增删结果
    /// 都不能在下次启动时丢。`None` 表示从未编辑过（走默认菜单），空数组
    /// 表示用户真的清空了菜单，两者不能混淆。
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn new_menu_round_trips_through_state() {
        let mut p = Persisted::default();
        assert!(p.new_menu.is_none(), "默认状态必须是「没编辑过」");
        p.new_menu = Some(vec![
            crate::newitem::MenuEntry { key: "md".into(), label: "笔记".into(), ..Default::default() },
            crate::newitem::MenuEntry { key: "txt".into(), label: String::new(), ..Default::default() },
        ]);
        let json = serde_json::to_string(&p).unwrap();
        let back: Persisted = serde_json::from_str(&json).unwrap();
        let items = back.new_menu.expect("must survive the round trip");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "md");
        assert_eq!(items[0].label, "笔记");
        assert_eq!(items[1].key, "txt");
        assert!(items[1].label.is_empty());

        // 清空菜单也要留住，不能被当成「没编辑过」。
        let mut q = Persisted::default();
        q.new_menu = Some(Vec::new());
        let back: Persisted = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
        assert_eq!(back.new_menu.map(|v| v.len()), Some(0));
    }

    /// 「新建」按钮主区的默认类型要跟着 state.json 走；没设过时必须是
    /// `None`（主区退回空白文件），不能默认成某个类型。
    #[test]
    fn default_new_round_trips_through_state() {
        let mut p = Persisted::default();
        assert!(p.default_new.is_none(), "默认状态是「没设过默认」");
        p.default_new = Some("md".into());
        let back: Persisted = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.default_new.as_deref(), Some("md"));

        // 老 state.json 里没有这个键时也必须能读出来。
        let legacy = r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;
        let old: Persisted = serde_json::from_str(legacy).expect("老配置必须兼容");
        assert!(old.default_new.is_none());
    }
}

#[cfg(test)]
mod favorite_order_tests {
    use super::{move_favorite, pin_favorite};
    use std::path::{Path, PathBuf};

    fn v() -> Vec<PathBuf> {
        vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")]
    }

    #[test]
    fn pin_moves_an_item_to_the_front() {
        let mut f = v();
        assert!(pin_favorite(&mut f, Path::new("c")));
        assert_eq!(f, vec![PathBuf::from("c"), PathBuf::from("a"), PathBuf::from("b")]);
    }

    /// 已在最前 / 不存在时不动，避免每次点置顶都白白置脏。
    #[test]
    fn pin_at_front_or_missing_is_a_noop() {
        let mut f = v();
        assert!(!pin_favorite(&mut f, Path::new("a")));
        assert!(!pin_favorite(&mut f, Path::new("zzz")));
        assert_eq!(f, v());
    }

    #[test]
    fn move_swaps_adjacent_and_clamps_at_the_ends() {
        let mut f = v();
        assert!(move_favorite(&mut f, Path::new("b"), -1));
        assert_eq!(f, vec![PathBuf::from("b"), PathBuf::from("a"), PathBuf::from("c")]);
        // 首项上移：越界不动。
        assert!(!move_favorite(&mut f, Path::new("b"), -1));
        // 末项下移：越界不动。
        assert!(!move_favorite(&mut f, Path::new("c"), 1));
        assert_eq!(f, vec![PathBuf::from("b"), PathBuf::from("a"), PathBuf::from("c")]);
    }
}

#[cfg(test)]
mod direct_open_tests {
    use super::is_direct_open_ext;
    use std::path::Path;

    #[test]
    fn launchers_and_protocols_open_directly() {
        for name in ["a.lnk", "b.URL", "c.exe", "d.appref-ms", "f.msi", "g.msix"] {
            assert!(is_direct_open_ext(Path::new(name)), "{name} 应直接执行");
        }
    }

    #[test]
    fn plain_data_files_go_through_the_open_with_dialog() {
        // 脚本依赖系统关联：没关联时直接执行会静默失败，应弹框。
        for name in ["a.docx", "b.txt", "c.pdf", "d.png", "e.zip", "noext",
                     "x.bat", "y.cmd", "z.ps1", "w.vbs"] {
            assert!(!is_direct_open_ext(Path::new(name)), "{name} 应弹打开方式框");
        }
    }
}

#[cfg(test)]
mod cloud_path_dispatch_tests {
    use super::{
        archive_source, begin_confirmed_cloud_logout, cloud_logout_blocks_clicks,
        filesystem_watch_allowed, is_cloud_listing_path, persisted_startup_paths, persistable_path,
        reader_source, request_cloud_logout, restorable_path_with_probe, CloudLogoutGate,
    };
    use std::path::{Path, PathBuf};
    use zenfile_core::model::Action;

    #[test]
    fn cloud_actions_carry_provider_ids_without_paths_or_urls() {
        assert!(matches!(
            Action::OpenCloudBrowser { provider: "pan123".into() },
            Action::OpenCloudBrowser { provider } if provider == "pan123"
        ));
        assert!(matches!(Action::CloseCloudLogin, Action::CloseCloudLogin));
        assert!(matches!(
            Action::OpenCloudLogin { provider: "mock".into() },
            Action::OpenCloudLogin { provider } if provider == "mock"
        ));
        assert!(matches!(
            Action::CloudLoginSubmit,
            Action::CloudLoginSubmit
        ));
        assert!(matches!(
            Action::CloudLogout { provider: "mock".into() },
            Action::CloudLogout { provider } if provider == "mock"
        ));
    }

    #[test]
    fn cloud_logout_modal_blocks_underlying_clicks_until_cancelled() {
        let mut ui = crate::cloud::ui::CloudUiState::default();
        assert!(!cloud_logout_blocks_clicks(&ui));

        ui.request_logout("mock");
        assert!(cloud_logout_blocks_clicks(&ui));

        ui.cancel_logout();
        assert!(!cloud_logout_blocks_clicks(&ui));
    }

    #[test]
    fn app_logout_request_does_not_create_worker_until_confirmed() {
        use crate::cloud::creds::Vault;
        use crate::cloud::provider::Session;
        use crate::cloud::ui::{CloudSessionJob, CloudUiState};
        use std::collections::HashMap;
        use std::sync::Arc;
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zf-app-logout-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let manager = Arc::new(crate::cloud::CloudManager::with_vault(Vault::new(
            root.clone(),
        )));
        manager
            .store_session(
                "mock",
                Session {
                    provider: "mock".into(),
                    account: "demo".into(),
                    secret: "session=demo".into(),
                    expires_at: None,
                },
            )
            .unwrap();
        let mut ui = CloudUiState::default();
        let mut jobs: HashMap<String, CloudSessionJob> = HashMap::new();

        assert_eq!(
            request_cloud_logout(&mut ui, None, &jobs, "mock"),
            CloudLogoutGate::Open
        );
        assert_eq!(ui.logout_confirm.as_deref(), Some("mock"));
        assert!(jobs.is_empty(), "request must not create a logout worker");
        assert!(manager.load_session("mock").unwrap().is_some());

        ui.cancel_logout();
        assert!(jobs.is_empty(), "cancel must not create a logout worker");
        assert!(manager.load_session("mock").unwrap().is_some());

        assert_eq!(
            request_cloud_logout(&mut ui, None, &jobs, "mock"),
            CloudLogoutGate::Open
        );
        assert!(begin_confirmed_cloud_logout(
            Arc::clone(&manager),
            &mut ui,
            None,
            &mut jobs,
            "mock".into(),
        ));
        assert!(ui.logout_confirm.is_none());
        assert!(jobs.contains_key("mock"), "confirm must enter deletion flow");

        let job = jobs.remove("mock").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = loop {
            if let Some(result) = job.slot.lock().unwrap().take() {
                break result;
            }
            assert!(Instant::now() < deadline, "logout worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        result.unwrap();
        assert!(manager.load_session("mock").unwrap().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_path_guard_rejects_malformed_namespaces_before_local_probe() {
        for path in [
            "::{ZENFILE-CLOUD}:../bad",
            "::{zenfile-cloud}:mock/docs",
            "::{ZENFILE-CLOUD}/mock/docs",
            r"::{ZENFILE-CLOUD}\mock\docs",
            "::{ZENFILE-CLOUD}-mock",
        ] {
            assert!(!restorable_path_with_probe(Path::new(path), |_| {
                panic!("malformed cloud namespace reached local is_dir: {path}")
            }));
        }
    }

    #[test]
    fn nested_virtual_cloud_sources_fail_before_dispatch_and_persistence() {
        let archive = r"::{ZENFILE-ARCHIVE}:::{ZENFILE-CLOUD}-bad\|";
        let reader = r"::{ZENFILE-READER}:::{ZENFILE-CLOUD}-bad";
        assert!(archive_source(Path::new(archive)).is_some());
        assert!(reader_source(Path::new(reader)).is_some());

        for path in [archive, reader] {
            assert!(crate::cloud::path::malformed_cloud_namespace(Path::new(path)), "{path}");
            assert!(!filesystem_watch_allowed(Path::new(path)), "{path}");
            assert!(!persistable_path(Path::new(path)), "{path}");
            assert!(!restorable_path_with_probe(Path::new(path), |_| {
                panic!("nested cloud source reached local is_dir: {path}")
            }));
        }

        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let paths = persisted_startup_paths([archive, reader, cloud.to_string_lossy().as_ref()]);
        assert_eq!(paths, vec![cloud]);
    }

    #[test]
    fn startup_path_guard_allows_valid_cloud_paths_without_local_probe() {
        for path in [
            PathBuf::from("::{ZENFILE-CLOUD}"),
            PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"),
        ] {
            assert!(restorable_path_with_probe(&path, |_| {
                panic!("valid cloud path reached local is_dir: {}", path.display())
            }));
        }
    }

    #[test]
    fn persisted_startup_paths_filter_malformed_and_keep_valid_cloud() {
        let local = std::env::temp_dir().join(format!("zf-startup-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local);
        std::fs::create_dir_all(&local).unwrap();
        let cloud = PathBuf::from("::{ZENFILE-CLOUD}:mock/docs");
        let inputs = [
            local.to_string_lossy().into_owned(),
            "::{ZENFILE-CLOUD}:../bad".into(),
            cloud.to_string_lossy().into_owned(),
            "::{zenfile-cloud}:mock/docs".into(),
        ];
        let paths = persisted_startup_paths(inputs.iter().map(String::as_str));

        assert_eq!(paths, vec![local.clone(), cloud]);
        assert!(persistable_path(&local));
        assert!(persistable_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
        assert!(!persistable_path(Path::new("::{ZENFILE-CLOUD}:../bad")));
        assert!(!persistable_path(Path::new("::{ZENFILE-CLOUD}-bad")));
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn cloud_paths_dispatch_before_filesystem_enumeration() {
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}")));
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock")));
        assert!(is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
    }

    #[test]
    fn cloud_paths_are_excluded_from_filesystem_watch_probes() {
        assert!(!filesystem_watch_allowed(&PathBuf::from("::{ZENFILE-CLOUD}:mock/docs")));
        assert!(filesystem_watch_allowed(&PathBuf::from(r"C:\Users\Administrator")));
    }

    #[test]
    fn ordinary_and_invalid_paths_keep_filesystem_dispatch() {
        assert!(!is_cloud_listing_path(&PathBuf::from(r"C:\Users\Administrator")));
        assert!(!is_cloud_listing_path(&PathBuf::from("::{ZENFILE-CLOUD}:../bad")));
        assert!(!is_cloud_listing_path(&PathBuf::from("cloud")));
    }
}

#[cfg(test)]
mod cloud_download_tests {
    use super::cloud_download_spec;
    use std::path::{Path, PathBuf};
    use zenfile_core::model::{classify, Entry};

    #[test]
    fn cloud_download_spec_uses_current_entry_and_default_provider_directory() {
        let entry = Entry {
            name: "readme.txt".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/readme.txt"),
            is_dir: false,
            size: 4 * 1024 * 1024,
            modified: 0,
            kind: classify(Path::new("readme.txt"), false),
            attributes: 0,
        };

        let spec = cloud_download_spec(&entry).expect("valid cloud file has a download spec");

        assert_eq!(spec.provider, "mock");
        assert_eq!(spec.remote_path, "/readme.txt");
        assert_eq!(spec.size, 4 * 1024 * 1024);
        assert_eq!(spec.dest.file_name().and_then(|name| name.to_str()), Some("readme.txt"));
        assert_eq!(spec.dest.parent().and_then(|path| path.file_name()).and_then(|name| name.to_str()), Some("mock"));
        assert_eq!(spec.dest.parent().and_then(Path::parent).and_then(|path| path.file_name()).and_then(|name| name.to_str()), Some("ZenFile"));
    }

    #[test]
    fn cloud_download_spec_rejects_directories_and_unknown_remote_paths() {
        let mut entry = Entry {
            name: "docs".into(),
            path: PathBuf::from("::{ZENFILE-CLOUD}:mock/docs"),
            is_dir: true,
            size: 0,
            modified: 0,
            kind: classify(Path::new("docs"), true),
            attributes: 0,
        };
        assert!(cloud_download_spec(&entry).is_none());
        entry.is_dir = false;
        entry.path = PathBuf::from("::{ZENFILE-CLOUD}:mock/../escape");
        assert!(cloud_download_spec(&entry).is_none());
    }
}

#[cfg(test)]
mod navigation_watch_tests {
    use super::{is_direct_parent, watch_result_is_current};
    use std::path::Path;

    #[test]
    fn stale_directory_watch_result_is_ignored() {
        assert!(!watch_result_is_current(7, 6));
    }

    #[test]
    fn current_directory_watch_result_is_accepted() {
        assert!(watch_result_is_current(7, 7));
    }

    #[test]
    fn back_restores_only_when_target_is_direct_parent() {
        assert!(is_direct_parent(
            Path::new(r"C:\parent\child"),
            Path::new(r"C:\parent")
        ));
        assert!(!is_direct_parent(
            Path::new(r"C:\parent\child"),
            Path::new(r"C:\other")
        ));
    }
}

#[cfg(test)]
mod working_set_trim_tests {
    use super::trim_due;
    use std::time::Duration;

    #[test]
    fn suspended_window_waits_for_the_trim_interval() {
        assert!(!trim_due(true, false, Duration::ZERO, Duration::from_secs(44)));
        assert!(trim_due(true, false, Duration::ZERO, Duration::from_secs(45)));
    }

    #[test]
    fn visible_window_requires_idle_time_and_trim_interval() {
        assert!(!trim_due(false, false, Duration::from_secs(11), Duration::from_secs(45)));
        assert!(!trim_due(false, false, Duration::from_secs(12), Duration::from_secs(44)));
        assert!(trim_due(false, false, Duration::from_secs(12), Duration::from_secs(45)));
    }

    #[test]
    fn busy_window_never_trims() {
        assert!(!trim_due(true, true, Duration::from_secs(90), Duration::from_secs(90)));
        assert!(!trim_due(false, true, Duration::from_secs(90), Duration::from_secs(90)));
    }
}


#[cfg(test)]
mod startup_critical_path_tests {
    use super::{
        apply_watch_result, atomic_write_file, merge_hash_cache, reset_watch_baseline,
        startup_baseline_for_mode, startup_state, startup_tasks_due,
        startup_tasks_for_ownership, HashCacheEntry, HotOwnership, Persisted,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use std::path::PathBuf;

    fn cache_entry(size: u64, mtime: u64, md5: &str) -> HashCacheEntry {
        HashCacheEntry {
            size,
            mtime,
            md5: md5.to_string(),
            sha1: format!("sha1-{md5}"),
            sha256: format!("sha256-{md5}"),
        }
    }

    #[test]
    fn startup_state_uses_the_loaded_snapshot_without_a_second_read() {
        let persisted = Persisted {
            silent_start: true,
            window: Some([12.0, 34.0, 900.0, 700.0]),
            maximized: true,
            ..Default::default()
        };

        let state = startup_state(&persisted);

        assert!(state.silent_start);
        assert_eq!(state.window, Some([12.0, 34.0, 900.0, 700.0]));
        assert!(state.maximized);
    }

    #[test]
    fn startup_tasks_wait_until_the_post_first_frame_deadline() {
        let now = Instant::now();
        assert!(!startup_tasks_due(true, None, now), "first frame only schedules");
        assert!(!startup_tasks_due(true, Some(now + Duration::from_millis(99)), now));
        assert!(startup_tasks_due(true, Some(now), now));
        assert!(startup_tasks_due(true, Some(now - Duration::from_millis(1)), now));
    }

    #[test]
    fn startup_tasks_do_not_run_when_not_pending() {
        let now = Instant::now();
        assert!(!startup_tasks_due(false, None, now));
        assert!(!startup_tasks_due(false, Some(now - Duration::from_secs(1)), now));
    }

    #[test]
    fn hot_handoff_arms_startup_tasks_only_for_the_main_owner() {
        assert!(startup_tasks_for_ownership(true, HotOwnership::Main));
        assert!(!startup_tasks_for_ownership(true, HotOwnership::Detached));
        assert!(!startup_tasks_for_ownership(false, HotOwnership::Main));
    }

    #[test]
    fn cold_start_skips_startup_baseline_capture_but_hot_start_captures_it() {
        let baseline = serde_json::json!({ "dark": true });
        let captured = startup_baseline_for_mode(false, || {
            panic!("cold start must not serialize a startup baseline");
        });
        assert!(captured.is_none());

        let captured = startup_baseline_for_mode(true, || Some(baseline.clone()));
        assert_eq!(captured, Some(baseline));
    }

    #[test]
    fn watch_baseline_updates_stamp_without_scheduling_a_refresh() {
        let now = Instant::now();
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64))]);
        let mut pending = HashMap::from([(1u64, now)]);

        apply_watch_result(
            1,
            (30, 40),
            true,
            true,
            &mut stamps,
            &mut pending,
            now,
        );

        assert_eq!(stamps.get(&1), Some(&(30, 40)));
        assert!(!pending.contains_key(&1));
    }

    #[test]
    fn ordinary_watch_result_still_schedules_a_changed_directory() {
        let now = Instant::now();
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64))]);
        let mut pending = HashMap::new();

        apply_watch_result(
            1,
            (30, 40),
            true,
            false,
            &mut stamps,
            &mut pending,
            now,
        );

        assert_eq!(stamps.get(&1), Some(&(30, 40)));
        assert_eq!(pending.get(&1), Some(&now));
    }

    #[test]
    fn atomic_hash_cache_write_replaces_the_target_and_leaves_no_temp() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-atomic-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::write(&target, br#"{"old":true}"#).unwrap();

        atomic_write_file(&target, br#"{"new":true}"#).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), br#"{"new":true}"#);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_hash_cache_write_failure_cleans_its_temp_file() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-failure-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::create_dir(&target).unwrap();

        let result = atomic_write_file(&target, br#"{"new":true}"#);

        assert!(result.is_err(), "renaming over a directory must fail");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_hash_cache_write_is_safe_for_concurrent_readers_and_writers() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zf-hash-cache-concurrent-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("hash_cache.json");
        std::fs::write(&target, br#"{"payload":""}"#).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::clone(&done);
        let reader_target = target.clone();
        let reader = std::thread::spawn(move || {
            let mut failures = Vec::new();
            while !reader_done.load(Ordering::Acquire) {
                match std::fs::read_to_string(&reader_target)
                    .map_err(|error| error.to_string())
                    .and_then(|body| {
                        serde_json::from_str::<serde_json::Value>(&body)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    }) {
                    Ok(()) => {}
                    Err(error) => failures.push(error),
                }
                std::thread::yield_now();
            }
            failures
        });

        let mut writers = Vec::new();
        for writer in 0..8u64 {
            let target = target.clone();
            writers.push(std::thread::spawn(move || {
                for iteration in 0..24u64 {
                    let body = format!(
                        "{{\"writer\":{writer},\"iteration\":{iteration},\"payload\":\"{}\"}}",
                        "x".repeat(257 + (writer * 31 + iteration) as usize)
                    );
                    atomic_write_file(&target, body.as_bytes())
                        .unwrap_or_else(|error| panic!("writer {writer} failed: {error}"));
                }
            }));
        }
        for writer in writers {
            writer.join().unwrap();
        }
        done.store(true, Ordering::Release);
        let failures = reader.join().unwrap();

        assert!(failures.is_empty(), "reader observed torn writes: {failures:?}");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert!(saved["writer"].is_u64());
        assert!(saved["payload"].is_string());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("hash_cache.json")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_hash_load_merges_old_entries_without_replacing_live_ones() {
        let live_path = PathBuf::from("live.txt");
        let old_path = PathBuf::from("old.txt");
        let cache = Arc::new(Mutex::new(HashMap::from([(
            live_path.clone(),
            cache_entry(20, 200, "live"),
        )])));
        let loaded = HashMap::from([
            (live_path, cache_entry(10, 100, "stale")),
            (old_path.clone(), cache_entry(30, 300, "old")),
        ]);

        merge_hash_cache(&cache, loaded);

        let guard = cache.lock().unwrap();
        assert_eq!(guard.len(), 2);
        assert_eq!(guard[&old_path].md5, "old");
        let live = guard.iter().find(|(path, _)| path.as_os_str() == "live.txt").unwrap().1;
        assert_eq!(live.size, 20);
        assert_eq!(live.mtime, 200);
        assert_eq!(live.md5, "live");
    }

    #[test]
    fn reset_watch_baseline_clears_only_the_requested_tab() {
        let mut stamps = HashMap::from([(1u64, (10u64, 20u64)), (2, (30, 40))]);
        let mut pending = HashMap::from([(1u64, Instant::now()), (2, Instant::now())]);
        let mut inflight = HashMap::from([(1u64, 7u64), (2, 8)]);

        reset_watch_baseline(1, &mut stamps, &mut pending, &mut inflight);

        assert!(!stamps.contains_key(&1));
        assert!(!pending.contains_key(&1));
        assert!(!inflight.contains_key(&1));
        assert_eq!(stamps.get(&2), Some(&(30, 40)));
        assert!(pending.contains_key(&2));
        assert_eq!(inflight.get(&2), Some(&8));
    }
}

#[cfg(test)]
mod state_persistence_tests {
    use super::{
        Persisted, StateSaveQueue, StateSaveTicket, StateWriteControl, StateWriter,
        complete_before_deadline, initialized_persisted_snapshot,
        merge_persisted_with_disk, should_persist_state, state_temp_path,
        wait_for_state_save, write_state_file_at,
    };
    #[cfg(windows)]
    use super::acquire_state_file_mutex;
    use std::collections::HashSet;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use std::path::PathBuf;

    fn test_dir(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "zf-state-{label}-{}-{nonce}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn test_ticket() -> StateSaveTicket {
        let (_completion, receiver) = mpsc::channel();
        StateSaveTicket {
            generation: 1,
            receiver,
            control: std::sync::Arc::new(StateWriteControl::new()),
        }
    }

    fn persisted_with_view_mode(view_mode: &str) -> Persisted {
        Persisted {
            dark: true,
            view_mode: view_mode.to_string(),
            paths: vec!["C:\\Temp".to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn legacy_seventy_percent_zoom_migrates_to_one_once() {
        let mut legacy = Persisted::default();
        legacy.zoom = 0.7;
        let migrated = initialized_persisted_snapshot(legacy);
        assert_eq!(migrated.zoom, 1.0, "an untouched 70% profile must start at 100%");
        assert!(migrated.zoom_migrated);

        let mut chosen = Persisted::default();
        chosen.zoom = 0.7;
        chosen.zoom_migrated = true;
        assert_eq!(
            initialized_persisted_snapshot(chosen).zoom,
            0.7,
            "a zoom the user picked after the migration must survive",
        );
    }

    #[test]
    fn state_writer_serializes_persisted_snapshot_on_the_worker_thread() {
        let dir = test_dir("writer-persisted");
        let target = dir.join("state.json");
        let writer = StateWriter::spawn(target.clone());
        let mut ticket = writer
            .enqueue(persisted_with_view_mode("Details"), 1)
            .unwrap();

        wait_for_state_save(&mut ticket.receiver, Instant::now() + Duration::from_secs(2))
            .expect("writer must complete")
            .expect("persisted snapshot must serialize and write");

        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], true);
        assert_eq!(saved["view_mode"], "Details");
        assert_eq!(saved["paths"], serde_json::json!(["C:\\Temp"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_normalization_materializes_layout_and_defaults_for_baseline() {
        let persisted: Persisted = serde_json::from_str(
            r#"{
                "dark": true,
                "show_nav": false,
                "show_preview": true,
                "view_mode": "Details",
                "sort": "Name",
                "desc": false,
                "zoom": 9.0,
                "rename_click_ms": 1,
                "dialog_bar": false
            }"#,
        )
        .unwrap();

        let snapshot = serde_json::to_value(initialized_persisted_snapshot(persisted)).unwrap();

        assert_eq!(snapshot["layout"]["show_nav"], false);
        assert_eq!(snapshot["layout"]["show_preview"], true);
        assert_eq!(
            snapshot["layout"]["blueprint_version"],
            zenfile_core::model::LAYOUT_BLUEPRINT_VERSION,
        );
        assert!(snapshot["columns"].is_object(), "default columns must be explicit in the baseline");
        assert_eq!(snapshot["zoom"], 2.0);
        assert_eq!(snapshot["rename_click_ms"], 200);
        assert_eq!(snapshot["dialog_mode"], 0);
    }

    #[test]
    fn app_persistence_snapshot_is_a_cloneable_in_memory_value() {
        let _: fn(&super::App) -> Option<Persisted> = super::App::persisted_snapshot;
        let snapshot = Persisted {
            dark: false,
            view_mode: "Details".to_string(),
            paths: vec!["C:\\Temp".to_string()],
            ..Default::default()
        };

        let cloned = snapshot.clone();

        assert!(!cloned.dark);
        assert_eq!(cloned.view_mode, "Details");
        assert_eq!(cloned.paths, vec!["C:\\Temp"]);
    }

    #[test]
    fn expired_deadline_skips_the_in_memory_snapshot_closure() {
        let result: Option<Persisted> = complete_before_deadline(
            Instant::now() - Duration::from_millis(1),
            || panic!("an expired deadline must not start snapshot construction"),
        );

        assert!(result.is_none());
    }

    #[test]
    fn deadline_rejects_snapshot_construction_that_finishes_after_the_budget() {
        let result = complete_before_deadline(Instant::now() + Duration::from_millis(5), || {
            std::thread::sleep(Duration::from_millis(30));
            Some(Persisted::default())
        });

        assert!(result.is_none(), "late snapshot construction must not be enqueued");
    }

    #[test]
    fn handoff_merge_keeps_unchanged_fields_from_the_latest_disk_state() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = baseline.clone();
        let disk = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": false, "width": 320.0 },
            "window": [40.0, 50.0, 1100.0, 800.0]
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 320.0 },
                "window": [40.0, 50.0, 1100.0, 800.0]
            }),
        );
    }

    #[test]
    fn handoff_merge_keeps_user_changes_from_the_current_snapshot() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": true, "width": 360.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let disk = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": false, "width": 320.0 },
            "window": [40.0, 50.0, 1100.0, 800.0]
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 360.0 },
                "window": [40.0, 50.0, 1100.0, 800.0]
            }),
        );
    }

    #[test]
    fn handoff_merge_falls_back_to_current_for_fields_missing_on_disk() {
        let baseline = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": true, "width": 220.0 },
            "window": [10.0, 20.0, 900.0, 700.0]
        });
        let current = serde_json::json!({
            "dark": false,
            "layout": { "show_nav": true, "width": 360.0 },
            "window": [10.0, 20.0, 900.0, 700.0],
            "new_field": "current-only"
        });
        let disk = serde_json::json!({
            "dark": true,
            "layout": { "show_nav": false }
        });

        assert_eq!(
            merge_persisted_with_disk(current, &baseline, disk),
            serde_json::json!({
                "dark": false,
                "layout": { "show_nav": false, "width": 360.0 },
                "window": [10.0, 20.0, 900.0, 700.0],
                "new_field": "current-only"
            }),
        );
    }

    #[test]
    fn only_the_main_non_hot_window_generates_a_persistence_snapshot() {
        assert!(should_persist_state(true, false));
        assert!(!should_persist_state(false, false));
        assert!(!should_persist_state(true, true));
        assert!(!should_persist_state(false, true));
    }

    #[test]
    fn temporary_paths_are_unique_across_concurrent_writers() {
        let target = test_dir("temp-paths").join("state.json");
        let mut paths = HashSet::new();
        let mut threads = Vec::new();
        for _ in 0..8 {
            let target = target.clone();
            threads.push(std::thread::spawn(move || {
                (0..32)
                    .map(|_| state_temp_path(&target))
                    .collect::<Vec<_>>()
            }));
        }
        for thread in threads {
            for path in thread.join().unwrap() {
                assert_eq!(path.parent(), target.parent());
                assert!(paths.insert(path), "temporary path was reused");
            }
        }
        assert_eq!(paths.len(), 8 * 32);
    }

    #[test]
    fn concurrent_writes_leave_one_complete_json_document_and_no_temp_files() {
        let dir = test_dir("concurrent-write");
        let target = dir.join("state.json");
        let mut threads = Vec::new();
        for writer in 0..6_u32 {
            let target = target.clone();
            threads.push(std::thread::spawn(move || {
                for seq in 0..12_u32 {
                    let body = format!(
                        r#"{{"writer":{writer},"seq":{seq},"payload":"{}"}}"#,
                        "x".repeat(2048)
                    );
                    write_state_file_at(&target, &body)
                        .unwrap_or_else(|error| panic!("writer {writer} seq {seq}: {error}"));
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let text = std::fs::read_to_string(&target).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(value["writer"].is_u64());
        assert!(value["seq"].is_u64());
        assert_eq!(value["payload"].as_str().unwrap().len(), 2048);

        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "temporary files must not remain");
        assert_eq!(entries[0].file_name(), target.file_name().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_replace_cleans_its_temporary_file() {
        let dir = test_dir("failed-replace");
        let target = dir.join("state.json");
        std::fs::create_dir(&target).unwrap();

        assert!(write_state_file_at(&target, r#"{"ok":true}"#).is_err());
        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "failed write left a temporary file");
        assert_eq!(entries[0].file_name(), target.file_name().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_wait_uses_a_real_bounded_channel_receive() {
        let (sender, mut receiver) = mpsc::channel();
        let slow_sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = sender.send(());
        });

        let deadline = Instant::now() + super::EXIT_SAVE_WAIT;
        let started = Instant::now();
        let completed = wait_for_state_save(&mut receiver, deadline);
        let elapsed = started.elapsed();

        assert!(completed.is_none(), "slow sender must not be awaited to completion");
        assert!(
            elapsed < Duration::from_millis(300),
            "exit wait must return well before the slow sender, took {elapsed:?}",
        );
        slow_sender.join().unwrap();
    }

    #[test]
    fn ordinary_save_queue_holds_only_one_unfinished_ticket() {
        let mut queue = StateSaveQueue::default();
        let first = test_ticket();

        assert!(queue.push(first));
        assert!(!queue.push(test_ticket()), "a pending ordinary save must block enqueue");
        assert!(!queue.is_empty());

        queue.take();
        assert!(queue.is_empty());
        assert!(queue.push(test_ticket()), "a completed ticket must admit the latest snapshot");
    }

    #[test]
    fn exit_cancels_pending_ticket_before_queueing_the_final_snapshot() {
        let dir = test_dir("exit-priority");
        let target = dir.join("state.json");
        let writer = StateWriter::spawn(target.clone());
        let mut queue = StateSaveQueue::default();
        // Hold the process writer lock so the ordinary request is definitely
        // still pending when exit cancels it and queues the final snapshot.
        let writer_lock = super::STATE_WRITE_LOCK.lock().unwrap();
        let old = writer
            .enqueue(persisted_with_view_mode("Old"), 1)
            .unwrap();
        assert!(queue.push(old));

        // Simulate on_exit's ordering: cancel first, clear, then enqueue final.
        queue.cancel_pending();
        assert!(queue.is_empty());
        let final_save = writer.enqueue(persisted_with_view_mode("Final"), 2).unwrap();
        assert!(queue.push(final_save));
        drop(writer_lock);

        let mut final_ticket = queue.take().unwrap();
        wait_for_state_save(&mut final_ticket.receiver, Instant::now() + Duration::from_secs(5))
            .expect("final save must complete")
            .unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["view_mode"], "Final");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_writer_preserves_fifo_order_and_final_snapshot_wins() {
        let dir = test_dir("writer-fifo");
        let target = dir.join("state.json");
        let writer = super::StateWriter::spawn(target.clone());

        let old = writer
            .enqueue(persisted_with_view_mode("Old"), 1)
            .unwrap();
        let final_save = writer
            .enqueue(persisted_with_view_mode("Final"), 2)
            .unwrap();

        let mut completion_order = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while completion_order.len() < 2 && Instant::now() < deadline {
            if let Ok(result) = old.receiver.try_recv() {
                result.unwrap();
                completion_order.push(1);
            }
            if let Ok(result) = final_save.receiver.try_recv() {
                result.unwrap();
                completion_order.push(2);
            }
            if completion_order.len() < 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        assert_eq!(completion_order, vec![1, 2], "completions must follow FIFO enqueue order");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            saved["view_mode"], "Final",
            "the final queued snapshot must be the last writer",
        );
        let entries = std::fs::read_dir(&dir).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(entries.len(), 1, "writer must clean temporary files");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_writer_returns_failure_to_the_requesting_app() {
        let dir = test_dir("writer-failure");
        let target = dir.join("state.json");
        std::fs::create_dir(&target).unwrap();
        let writer = super::StateWriter::spawn(target.clone());

        let ticket = writer.enqueue(Persisted::default(), 1).unwrap();
        let result = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(result.is_err(), "failed state write must be returned to App");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_read_failure_returns_error_without_creating_the_target() {
        let dir = test_dir("merge-missing-disk");
        let target = dir.join("state.json");
        let writer = super::StateWriter::spawn(target.clone());
        let baseline = serde_json::json!({ "dark": true });
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: false, ..Default::default() },
                1,
                Some(baseline),
                false,
            )
            .unwrap();

        let error = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();

        assert!(error.contains("read"), "failure must identify the disk read: {error}");
        assert!(!target.exists(), "a failed merge must not create state.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_parse_failure_preserves_the_existing_target() {
        let dir = test_dir("merge-invalid-disk");
        let target = dir.join("state.json");
        let original = "{this is not valid json";
        std::fs::write(&target, original).unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let baseline = serde_json::json!({ "dark": true });
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: false, ..Default::default() },
                1,
                Some(baseline),
                false,
            )
            .unwrap();

        let error = ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();

        assert!(error.contains("parse"), "failure must identify JSON parsing: {error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_merge_reads_the_latest_disk_document_before_writing() {
        let dir = test_dir("merge-latest-disk");
        let target = dir.join("state.json");
        std::fs::write(
            &target,
            r#"{"dark":false,"layout":{"show_nav":false},"disk_only":7}"#,
        )
        .unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let baseline_persisted = Persisted {
            layout: Some(zenfile_core::model::LayoutConfig {
                show_nav: true,
                nav_width: 220.0,
                ..Default::default()
            }),
            ..persisted_with_view_mode("Details")
        };
        let baseline = serde_json::to_value(baseline_persisted).unwrap();
        let current = Persisted {
            layout: Some(zenfile_core::model::LayoutConfig {
                show_nav: true,
                nav_width: 360.0,
                ..Default::default()
            }),
            ..persisted_with_view_mode("Details")
        };
        let ticket = writer
            .enqueue_with_options(current, 1, Some(baseline), false)
            .unwrap();

        ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], false);
        assert_eq!(saved["layout"]["show_nav"], false);
        assert_eq!(saved["layout"]["nav_width"], 360.0);
        assert_eq!(saved["disk_only"], 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordinary_save_without_merge_replaces_an_unreadable_old_document() {
        let dir = test_dir("ordinary-overwrite");
        let target = dir.join("state.json");
        std::fs::write(&target, "not json").unwrap();
        let writer = super::StateWriter::spawn(target.clone());
        let ticket = writer
            .enqueue_with_options(
                Persisted { dark: true, ..Default::default() },
                1,
                None,
                false,
            )
            .unwrap();

        ticket.receiver.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(saved["dark"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_cleanup_removes_only_stale_temps_from_dead_processes() {
        let dir = test_dir("stale-temp-cleanup");
        let target = dir.join("state.json");
        let old_dead = dir.join("state.json.0.1.tmp");
        let old_active = dir.join(format!("state.json.{}.2.tmp", std::process::id()));
        let fresh_dead = dir.join("state.json.0.3.tmp");
        for path in [&old_dead, &old_active, &fresh_dead] {
            std::fs::write(path, b"temp").unwrap();
        }

        let now = std::time::SystemTime::now();
        let old = now - Duration::from_secs(6 * 60);
        for (path, modified) in [(&old_dead, old), (&old_active, old), (&fresh_dead, now)] {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            let times = std::fs::FileTimes::new().set_modified(modified);
            file.set_times(times).unwrap();
        }

        super::cleanup_stale_state_temps(&target, now);

        assert!(!old_dead.exists(), "old temp from a dead process must be removed");
        assert!(old_active.exists(), "temp owned by a live process must be preserved");
        assert!(fresh_dead.exists(), "recent temp may still be active and must be preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timed_out_write_cancellation_is_non_blocking_and_leaves_cleanup_to_raii() {
        let dir = test_dir("cancel-nonblocking");
        let temp = dir.join("state.json.123.1.tmp");
        std::fs::write(&temp, b"partial").unwrap();
        let control = StateWriteControl::new();

        let started = Instant::now();
        control.cancel();
        let elapsed = started.elapsed();

        assert!(control.cancelled.load(std::sync::atomic::Ordering::Acquire));
        assert!(temp.exists(), "cancel must not synchronously remove the writer's temp file");
        assert!(elapsed < Duration::from_millis(50), "cancel must only publish an atomic flag");
        std::fs::remove_file(&temp).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hot_handoff_claims_persistence_and_tray_only_when_it_owns_the_main_slot() {
        use super::HotOwnership;

        assert_eq!(HotOwnership::from_claim(Some(true)), HotOwnership::Main);
        assert!(HotOwnership::Main.persist_paths());
        assert!(HotOwnership::Main.owns_tray());

        assert_eq!(HotOwnership::from_claim(Some(false)), HotOwnership::Detached);
        assert_eq!(HotOwnership::from_claim(None), HotOwnership::Detached);
        assert!(!HotOwnership::Detached.persist_paths());
        assert!(!HotOwnership::Detached.owns_tray());
    }

    #[test]
    fn state_retry_backoff_grows_and_is_bounded() {
        use super::next_state_retry_delay;

        assert_eq!(next_state_retry_delay(Duration::ZERO), Duration::from_millis(500));
        assert_eq!(
            next_state_retry_delay(Duration::from_millis(500)),
            Duration::from_secs(1),
        );
        assert_eq!(
            next_state_retry_delay(Duration::from_secs(8)),
            Duration::from_secs(8),
        );
    }

    #[test]
    fn exit_wait_budget_starts_before_serialization_not_after_enqueue() {
        let (sender, mut receiver) = mpsc::channel();
        let slow_sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            let _ = sender.send(());
        });

        // Serialization consumed 100ms of the same 120ms exit budget.
        let deadline = Instant::now() + super::EXIT_SAVE_WAIT;
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        let completed = wait_for_state_save(&mut receiver, deadline);
        let elapsed = started.elapsed();

        assert!(completed.is_none(), "the remaining 20ms budget must time out");
        assert!(
            elapsed < Duration::from_millis(80),
            "exit wait restarted a fresh 120ms budget after serialization: {elapsed:?}",
        );
        slow_sender.join().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn named_mutex_is_released_when_guard_drops_while_thread_stays_alive() {
        use std::os::windows::ffi::OsStrExt;
        use std::sync::mpsc;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::CreateMutexW;

        // Keep the named object alive across thread A's Drop, as another
        // process with an open handle would. Otherwise CloseHandle destroys the
        // last handle and thread B silently creates a fresh mutex.
        let name = std::ffi::OsStr::new("Local\\ZenFile_StateJson_Write")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let keeper = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        assert!(!keeper.is_null(), "failed to create keeper mutex handle");

        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (drop_tx, drop_rx) = mpsc::channel();
        let (dropped_tx, dropped_rx) = mpsc::channel();
        let (keepalive_tx, keepalive_rx) = mpsc::channel();

        let thread_a = std::thread::spawn(move || {
            let guard = acquire_state_file_mutex()
                .expect("thread A must acquire the state mutex")
                .expect("thread A must not time out");
            acquired_tx.send(()).unwrap();
            drop_rx.recv().unwrap();
            drop(guard);
            dropped_tx.send(()).unwrap();
            // Keep the owning thread alive after Drop. Closing the handle alone
            // does not release ownership while this thread remains alive.
            keepalive_rx.recv().unwrap();
        });

        acquired_rx.recv().unwrap();
        drop_tx.send(()).unwrap();
        dropped_rx.recv().unwrap();

        let started = Instant::now();
        let guard_b = acquire_state_file_mutex().expect("thread B must acquire the state mutex");
        assert!(
            guard_b.is_some(),
            "thread B was blocked after thread A dropped its guard; Drop must call ReleaseMutex",
        );
        assert!(
            started.elapsed() < Duration::from_millis(80),
            "thread B did not acquire the mutex immediately after Drop",
        );
        drop(guard_b);

        keepalive_tx.send(()).unwrap();
        thread_a.join().unwrap();
        unsafe { CloseHandle(keeper) };
    }
}







/// 曲线配置是后加的持久化字段：这里锁的是「旧状态文件缺字段时仍然得到默认
/// 三条曲线」，以及越界值不会把界面带进一条曲线都没有的状态。
#[cfg(test)]
mod opchart_persist_tests {
    use super::*;
    use crate::opchart::{OpChartCfg, Series, PALETTE};

    const LEGACY_STATE: &str =
        r#"{"dark":true,"show_nav":true,"show_preview":true,"view_mode":"Details","sort":"Name","desc":false}"#;

    fn assert_copy<T: Copy>() {}

    #[test]
    fn legacy_state_defaults_op_chart_to_speed_read_and_write() {
        let persisted: Persisted = serde_json::from_str(LEGACY_STATE).unwrap();
        let snapshot = initialized_persisted_snapshot(persisted);
        let default = OpChartCfg::default();
        assert_eq!(snapshot.op_chart_active, default.active);
        assert_eq!(snapshot.op_chart_colors, default.colors);
        let cfg = normalized_op_chart(snapshot.op_chart_active, snapshot.op_chart_colors);
        assert_eq!(cfg, default);
        assert_eq!(cfg.active_count(), 3);
        assert!(cfg.on(Series::Speed) && cfg.on(Series::DiskRead) && cfg.on(Series::DiskWrite));
    }

    #[test]
    fn op_chart_settings_round_trip_through_state_json() {
        let mut p = Persisted::default();
        p.op_chart_active = Series::Speed.bit() | Series::Cpu.bit();
        p.op_chart_colors = [5, 4, 3, 2, 1, 0];
        let json = serde_json::to_string(&p).unwrap();
        // 字段名保持现有风格（snake_case），与前面的开关一致。
        assert!(json.contains("\"op_chart_active\"") && json.contains("\"op_chart_colors\""));
        let back: Persisted = serde_json::from_str(&json).unwrap();
        let back = initialized_persisted_snapshot(back);
        assert_eq!(back.op_chart_active, p.op_chart_active);
        assert_eq!(back.op_chart_colors, p.op_chart_colors);
    }

    #[test]
    fn broken_op_chart_values_fall_back_instead_of_blanking_the_chart() {
        // 位越界：没有任何一条已知曲线，必须回落到默认三条。
        let cfg = normalized_op_chart(0b1000_0000, [0, 1, 2, 3, 4, 5]);
        assert_eq!(cfg.active, OpChartCfg::default().active);
        // 全 0 的启用位：旧文件缺字段的形态。
        let cfg = normalized_op_chart(0, [0, 1, 2, 3, 4, 5]);
        assert_eq!(cfg.active_count(), 3);
        // 颜色槽越界：逐个回落到序列自身下标，永远指向真实颜色。
        let cfg = normalized_op_chart(Series::Speed.bit(), [200, 9, 3, 4, 5, 6]);
        for s in Series::ALL {
            assert!((cfg.slot(s) as usize) < PALETTE.len());
        }
        assert_eq!(cfg.slot(Series::Speed), Series::Speed.index() as u8);
    }

    #[test]
    fn ui_config_carries_the_chart_settings_and_stays_copy() {
        assert_copy::<UiConfig>();
        assert_eq!(UiConfig::default().op_chart, OpChartCfg::default());
        let persisted = fresh_persisted();
        let snapshot = initialized_persisted_snapshot(persisted);
        let cfg = normalized_op_chart(snapshot.op_chart_active, snapshot.op_chart_colors);
        assert_eq!(cfg, UiConfig::default().op_chart);
    }

    // ---- 「曲线」页的三个 Action（App::apply_one 就调这三个函数）----------

    #[test]
    fn toggle_action_never_turns_the_last_curve_off() {
        // 只剩一条时必须点不动：全关之后图上只剩坐标轴，而且图例随曲线一起
        // 消失，用户再没有入口把它打开。设置页另有一条状态行说明这条规则。
        let mut cfg = OpChartCfg::default();
        // 默认三条：关掉两条都正常生效。
        assert!(opchart_toggle(&mut cfg, Series::Speed.index() as u8));
        assert!(opchart_toggle(&mut cfg, Series::DiskRead.index() as u8));
        assert_eq!(cfg.active_count(), 1);
        assert!(!opchart_toggle(&mut cfg, Series::DiskWrite.index() as u8), "最后一条不该被关掉");
        assert_eq!(cfg.active_count(), 1);
        assert!(cfg.on(Series::DiskWrite));
        // 再打开一条就恢复正常：开、关都生效。
        assert!(opchart_toggle(&mut cfg, Series::Cpu.index() as u8));
        assert_eq!(cfg.active_count(), 2);
        assert!(opchart_toggle(&mut cfg, Series::Cpu.index() as u8));
        assert_eq!(cfg.active_count(), 1);
        // 越界下标（历史 / 手改坏的状态文件）忽略，并且报告「没改」。
        assert!(!opchart_toggle(&mut cfg, 200));
        assert_eq!(cfg.active_count(), 1);
    }

    #[test]
    fn cycle_action_never_paints_two_curves_the_same_colour() {
        let mut cfg = OpChartCfg::default();
        let start = cfg.slot(Series::Speed);
        let mut back = false;
        for _ in 0..PALETTE.len() {
            assert!(opchart_cycle_color(&mut cfg, Series::Speed.index() as u8));
            let slot = cfg.slot(Series::Speed);
            assert!((slot as usize) < PALETTE.len(), "槽位必须落在调色板内");
            for other in Series::ALL {
                if other != Series::Speed {
                    assert_ne!(slot, cfg.slot(other),
                               "速度曲线撞上了「{}」的颜色", other.label());
                }
            }
            if slot == start { back = true; break; }
        }
        assert!(back, "只在空闲槽之间循环，一圈之内必须回到初始槽位");
        assert!(!opchart_cycle_color(&mut cfg, 99), "越界下标不该改配置");
    }

    #[test]
    fn reset_action_restores_the_factory_three_curves_and_palette() {
        let mut cfg = OpChartCfg { active: Series::Cpu.bit(), colors: [7, 7, 7, 7, 7, 7] };
        assert!(opchart_reset(&mut cfg));
        assert_eq!(cfg, OpChartCfg::default());
        // 默认就是用户要求的「速度 + 硬盘读取 + 硬盘写入」三条。
        assert_eq!(cfg.active_count(), 3);
        assert!(cfg.on(Series::Speed) && cfg.on(Series::DiskRead) && cfg.on(Series::DiskWrite));
        assert!(!cfg.on(Series::Cpu) && !cfg.on(Series::Ops) && !cfg.on(Series::DiskIo));
        // 本来就是默认值：不该再报「改过了」，否则每点一次就白写一次状态文件。
        assert!(!opchart_reset(&mut cfg), "无变化时不应标脏");
    }

    /// 坏状态文件可能把两个序列指到同一格：越界槽回落到「序列自身下标」，
    /// 而那一格正好被别的序列占着。归一化必须顺延到空槽，不能放过撞色。
    #[test]
    fn normalizing_op_chart_breaks_colliding_colour_slots() {
        let cfg = normalized_op_chart(Series::Speed.bit(), [3, 200, 0, 1, 2, 4]);
        let slots: Vec<u8> = Series::ALL.iter().map(|s| cfg.slot(*s)).collect();
        let mut uniq = slots.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), slots.len(), "归一化后仍有两条曲线同色: {slots:?}");
        for slot in &slots {
            assert!((*slot as usize) < PALETTE.len(), "槽位越界: {slots:?}");
        }
        // 第一个序列的合法且空闲的槽位必须原样保留：用户挑的颜色不能被顺手换掉。
        assert_eq!(cfg.slot(Series::Speed), 3);
    }
}

/// 「索引」页自动重建门控的纯函数契约。
///
/// 这一组测试**不碰 DLL、不碰 App、不碰时间**：门控判定全部由入参决定，所以
/// 跨午夜、边界包含、非法时间这些最容易写错的点可以逐条固定下来。
#[cfg(test)]
mod index_gate_tests {
    use super::*;

    /// 用例里的 `"HH:MM"` → 分钟数；写错时间格式会在这里直接炸，而不是悄悄通过。
    fn hm(s: &str) -> u32 {
        parse_hhmm(s).unwrap_or_else(|| panic!("用例里的 {s} 必须是合法 HH:MM"))
    }

    fn mins(n: u64) -> Duration { Duration::from_secs(n * 60) }

    #[test]
    fn parse_hhmm_only_accepts_strict_five_byte_times() {
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm("02:00"), Some(120));
        assert_eq!(parse_hhmm("23:59"), Some(23 * 60 + 59));
        // 首尾空白允许：用户从记事本粘过来常带空格。
        assert_eq!(parse_hhmm(" 07:30 "), Some(7 * 60 + 30));
        // 与 DLL 的 parse_hhmm 同一套严格规则：不补零、越界、全角冒号一律非法。
        for bad in ["", "7:30", "2:00", "07:3", "07:300", "24:00", "02:60",
                    "02：00", "aa:bb", "-1:00", "07-30"] {
            assert_eq!(parse_hhmm(bad), None, "「{bad}」不该被当成合法时间");
        }
    }

    #[test]
    fn schedule_window_same_day_is_start_inclusive_end_exclusive() {
        let (s, e) = (Some(hm("02:00")), Some(hm("06:00")));
        assert!(!schedule_window_open(true, s, e, 0), "00:00 在窗口之前");
        assert!(!schedule_window_open(true, s, e, hm("01:59")), "01:59 还没到");
        assert!(schedule_window_open(true, s, e, hm("02:00")), "起点包含");
        assert!(schedule_window_open(true, s, e, hm("03:30")), "窗口内部");
        assert!(schedule_window_open(true, s, e, hm("05:59")), "最后一分钟仍在内");
        assert!(!schedule_window_open(true, s, e, hm("06:00")), "终点不含");
        assert!(!schedule_window_open(true, s, e, hm("23:00")), "同天窗口不跨到夜里");
    }

    #[test]
    fn schedule_window_spans_midnight() {
        // 22:00–03:00：跨午夜是最容易写错的一档（写成 start<now<end 就永远不成立）。
        let (s, e) = (Some(hm("22:00")), Some(hm("03:00")));
        assert!(!schedule_window_open(true, s, e, hm("12:00")), "中午不在窗口内");
        assert!(!schedule_window_open(true, s, e, hm("21:59")), "21:59 还没开始");
        assert!(schedule_window_open(true, s, e, hm("22:00")), "起点包含");
        assert!(schedule_window_open(true, s, e, hm("23:59")), "午夜之前");
        assert!(schedule_window_open(true, s, e, hm("00:00")), "跨过午夜仍在窗口内");
        assert!(schedule_window_open(true, s, e, hm("02:59")), "凌晨仍未结束");
        assert!(!schedule_window_open(true, s, e, hm("03:00")), "终点不含");
    }

    #[test]
    fn equal_start_and_end_means_all_day() {
        let t = Some(hm("00:00"));
        for now in [0, 1, 12 * 60, 23 * 60 + 59] {
            assert!(schedule_window_open(true, t, t, now), "起止相等应视为全天");
        }
        let nine = Some(hm("09:00"));
        assert!(schedule_window_open(true, nine, nine, hm("08:59")));
    }

    #[test]
    fn schedule_gate_off_or_invalid_never_blocks() {
        let (s, e) = (Some(hm("02:00")), Some(hm("06:00")));
        assert!(!schedule_window_open(true, s, e, hm("12:00")));
        assert!(schedule_window_open(false, s, e, hm("12:00")), "关掉门控就该放行");
        // 解析失败按「不限制」处理：打错一个字不该让自动索引永久失效。
        assert!(schedule_window_open(true, None, e, hm("12:00")));
        assert!(schedule_window_open(true, s, None, hm("12:00")));
    }

    #[test]
    fn idle_gate_needs_enough_idle_time() {
        assert!(idle_gate_open(true, mins(5), 5, false), "正好到点即放行");
        assert!(idle_gate_open(true, mins(9), 5, false));
        assert!(!idle_gate_open(true, mins(4), 5, false), "差一秒都不行");
        assert!(!idle_gate_open(true, Duration::ZERO, 5, false));
    }

    #[test]
    fn idle_gate_is_closed_while_file_ops_run() {
        // 复制 / 移动 / 删除正在跑：即使已经空闲 30 分钟也不扫。
        assert!(!idle_gate_open(true, mins(30), 5, true));
        // 门控关掉时文件操作也不再是理由（用户明确要「按周期扫」）。
        assert!(idle_gate_open(false, Duration::ZERO, 5, true));
        assert!(idle_gate_open(false, Duration::ZERO, 5, false));
    }

    #[test]
    fn interval_gate_zero_means_manual_only() {
        assert!(!interval_gate_open(0, mins(10_000)), "0 = 只手动重建");
        assert!(!interval_gate_open(15, mins(14)), "还没到 15 分钟");
        assert!(interval_gate_open(15, mins(15)), "到点");
        assert!(interval_gate_open(60, mins(90)));
    }

    #[test]
    fn auto_due_requires_every_gate() {
        // 全开 → 到点。
        assert!(index_auto_due(true, false, true, true, true));
        // 任一条不满足都不许扫（与关系，逐个翻转验证）。
        assert!(!index_auto_due(false, false, true, true, true), "插件/自动关闭");
        assert!(!index_auto_due(true, true, true, true, true), "正在扫描");
        assert!(!index_auto_due(true, false, false, true, true), "周期未到");
        assert!(!index_auto_due(true, false, true, false, true), "输入不空闲");
        assert!(!index_auto_due(true, false, true, true, false), "不在时间段内");
    }

    #[test]
    fn frame_has_user_input_ignores_repaint_only_frames() {
        // 纯重绘帧：没有事件、指针没动、按钮没按下 —— 空闲计时必须继续走。
        assert!(!frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 1,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::new(0.0, 3.0),
            pointer_down: false,
        }));
        assert!(frame_has_user_input(InputProbe {
            events: 0,
            pointer_delta: egui::Vec2::ZERO,
            pointer_down: true,
        }));
    }

    #[test]
    fn cross_midnight_window_covers_a_full_night_of_idle_rebuilds() {
        // 组合用例：22:30–05:00 的窗口里，凌晨 01:00 必须允许自动扫描，
        // 而白天 10:00 必须不允许 —— 这是「夜里自动索引」的原始需求。
        let (s, e) = (Some(hm("22:30")), Some(hm("05:00")));
        assert!(schedule_window_open(true, s, e, hm("01:00")));
        assert!(!schedule_window_open(true, s, e, hm("10:00")));
        assert!(index_auto_due(
            true, false, interval_gate_open(60, mins(60)), 
            idle_gate_open(true, mins(6), 5, false),
            schedule_window_open(true, s, e, hm("01:00")),
        ));
        assert!(!index_auto_due(
            true, false, interval_gate_open(60, mins(60)),
            idle_gate_open(true, mins(6), 5, true),
            schedule_window_open(true, s, e, hm("01:00")),
        ), "夜里但文件操作还在跑，仍然不扫");
    }

    #[test]
    fn idle_origin_takes_the_later_of_input_and_gate_change() {
        let now = Instant::now();
        let long_ago = now - Duration::from_secs(3600);
        // 门控参数比输入晚 → 起点是门控时刻。
        assert_eq!(index_idle_origin(now - Duration::from_secs(600), now), now);
        // 输入比门控晚 → 起点是输入时刻。
        assert_eq!(index_idle_origin(now, long_ago), now);
        // 两者相同也无所谓，返回同一个即可。
        assert_eq!(index_idle_origin(now, now), now);
    }

    #[test]
    fn gate_param_change_blocks_the_first_tick_after_change() {
        // 场景：一小时没动过（`index_last_input` 很旧），用户在设置页刚把
        // idle_minutes / 启用开关改掉。旧实现拿那个旧戳去比空闲门，第一次 tick
        // 就直接通过 → 立刻全盘重建。
        let now = Instant::now();
        let stale = now - Duration::from_secs(3600);
        let before = IndexGateSig {
            auto_idle: true, idle_minutes: 5, auto_schedule: false,
            start: Some(hm("02:00")), end: Some(hm("06:00")),
        };
        let after = IndexGateSig { idle_minutes: 1, ..before };
        assert!(after.changed_from(Some(before)), "改 idle_minutes 必须算「参数变了」");
        assert!(!after.changed_from(Some(after)), "参数没变就不该反复重置");
        assert!(after.changed_from(None), "第一帧（还没记过签名）视为变化");

        // 参数刚变的那一帧：起点被抬到现在 → 空闲门关闭 → 不重建。
        let gate_at = now;
        let idle_ok = idle_gate_open(
            after.auto_idle, index_idle_origin(stale, gate_at).elapsed(),
            after.idle_minutes, false);
        assert!(!idle_ok, "参数刚变就立刻算空闲是 bug");
        assert!(!index_auto_due(true, false, true, idle_ok, true),
                "门控参数变化后的第一次 tick 不许自动重建");

        // 对照：参数没变、一小时没输入 → 该重建。
        let idle_ok = idle_gate_open(
            before.auto_idle, index_idle_origin(stale, stale).elapsed(),
            before.idle_minutes, false);
        assert!(idle_ok);
        assert!(index_auto_due(true, false, true, idle_ok, true));
    }

    #[test]
    fn gate_signature_tracks_every_gating_setting() {
        // 签名必须覆盖空闲门与时间段门的全部输入：漏一个就会回到「刚改完设置
        // 就立刻全盘重建」。
        let base = IndexGateSig {
            auto_idle: true, idle_minutes: 5, auto_schedule: true,
            start: Some(hm("02:00")), end: Some(hm("06:00")),
        };
        for changed in [
            IndexGateSig { auto_idle: false, ..base },
            IndexGateSig { idle_minutes: 30, ..base },
            IndexGateSig { auto_schedule: false, ..base },
            IndexGateSig { start: Some(hm("03:00")), ..base },
            IndexGateSig { end: Some(hm("07:00")), ..base },
        ] {
            assert!(changed.changed_from(Some(base)), "{changed:?} 没被签名捕捉到");
        }
        assert!(!base.changed_from(Some(base)));
    }
}
#[cfg(test)]
mod index_dir_stats_tests {
    use super::*;

    /// ready 快照：`s` 对目录是子树和，`k` 0/1/2 原样映射到 `IndexChild.state`。
    #[test]
    fn parses_ready_snapshot_with_subtree_sizes() {
        let js = r#"{"state":"ready","complete":true,"items":{
            "a.txt":{"s":10,"k":0,"d":0},"sub":{"s":900,"k":0,"d":1}}}"#;
        let s = parse_index_dir_stats(js);
        assert_eq!(s.missing_state, 2);
        assert_eq!(s.children.len(), 2);
        assert_eq!(s.children.get("a.txt").copied(), Some(IndexChild { size: 10, state: 0 }));
        assert_eq!(s.children.get("sub").copied(), Some(IndexChild { size: 900, state: 0 }));
    }

    /// 「表里没有这个名字」的状态必须由插件 state 推导：
    /// 扫描中 = 1（画扫光），其余 = 2（只剩轨道）。idle 尤其不能当成扫描中，
    /// 否则没建过索引的机器上整页文件会永远在扫光。
    #[test]
    fn unknown_names_are_busy_only_while_scanning() {
        let scanning = parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"items":{"a.txt":{"s":3,"k":1,"d":0}}}"#);
        assert_eq!(scanning.missing_state, 1);
        assert_eq!(scanning.children.get("a.txt").map(|c| c.state), Some(1));

        let ready = parse_index_dir_stats(r#"{"state":"ready","complete":true,"items":{}}"#);
        assert_eq!(ready.missing_state, 2);

        let idle = parse_index_dir_stats(r#"{"state":"idle","complete":false,"items":{}}"#);
        assert_eq!(idle.missing_state, 2);

        let error = parse_index_dir_stats(r#"{"state":"error","complete":false,"items":{}}"#);
        assert_eq!(error.missing_state, 2);
    }

    /// 坏 JSON / 缺字段一律退化成「空表 + 未收录」，绝不 panic，也绝不把
    /// 未知字段当成「已完整索引」（那会画出假的实心霓虹条）。
    #[test]
    fn malformed_json_degrades_to_an_empty_absent_snapshot() {
        for bad in ["", "not json", "{}", r#"{"items":[]}"#, r#"{"state":"ready"}"#] {
            let s = parse_index_dir_stats(bad);
            assert!(s.children.is_empty(), "bad input must not invent children: {bad}");
            assert_eq!(s.missing_state, 2);
        }
    }

    /// `k` 超出 0..2 时夹到 2（未收录），不会被当成已索引。
    #[test]
    fn out_of_range_state_clamps_to_absent() {
        let s = parse_index_dir_stats(r#"{"state":"ready","complete":true,
            "items":{"a":{"s":1,"k":9,"d":0}}}"#);
        assert_eq!(s.children.get("a").map(|c| c.state), Some(2));
    }

    /// 状态串只做子串查找，不反序列化整份 JSON。
    #[test]
    fn index_state_is_read_without_a_full_parse() {
        assert_eq!(index_status_state(r#"{"state":"scanning","entries":1}"#), "scanning");
        assert_eq!(index_status_state(r#"{"state":"ready","entries":1}"#), "ready");
        assert_eq!(index_status_state(r#"{"entries":1}"#), "");
        assert_eq!(index_status_state(""), "");
    }

    /// 新 ABI 的顶层 `truncated`：`items` 被截断只是「少画几行」，**不是错误**。
    /// 解析器必须忽略未知 / 新增的顶层字段，照常交出状态和已有的子项，
    /// 这条目录的缓存也照常用；`truncated` 本身要**显式**读出来（缺省 false），
    /// 供状态栏的「只覆盖前 N 项」提示使用。
    #[test]
    fn truncated_flag_is_read_without_degrading_the_snapshot() {
        let full = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"items":{"a.txt":{"s":10,"k":0,"d":0}}}"#);
        let cut = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"truncated":true,
                "items":{"a.txt":{"s":10,"k":0,"d":0}}}"#);
        assert_eq!(cut.missing_state, full.missing_state);
        assert_eq!(cut.children.len(), 1);
        assert_eq!(cut.children.get("a.txt").copied(),
                   Some(IndexChild { size: 10, state: 0 }));
        // 截断标记被显式读到；缺字段 / 类型不对一律当 false（不能猜）。
        assert!(!full.truncated, "没有 truncated 字段时必须当 false");
        assert!(cut.truncated, "truncated:true 必须被读到");
        assert!(!parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"truncated":"yes","items":{}}"#).truncated,
            "非布尔的 truncated 不能当真");
        // 截断不能把「扫描中」变成「已完整」，也不能反过来。
        let cut_scanning = parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"truncated":true,"items":{}}"#);
        assert_eq!(cut_scanning.missing_state, 1);
        assert!(cut_scanning.truncated);
        // 全是未知字段的响应也一样（未来插件加字段不该让整列退化）。
        let unknown = parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"v":2,"note":"x","items":{}}"#);
        assert_eq!(unknown.missing_state, 2);
        assert!(unknown.children.is_empty());
        assert!(!unknown.truncated);
    }

    /// 缓存预算：只按目录数封顶不够（一个 20,000 条的大目录能吃掉几 MB），
    /// 必须再按估算字节淘汰。
    #[test]
    fn cache_is_bounded_by_bytes_not_only_by_directory_count() {
        fn snapshot(items: usize, used: u64) -> IndexDirStats {
            let mut m: HashMap<String, IndexChild> = HashMap::new();
            for i in 0..items {
                m.insert(format!("item-file-{i:06}.txt"), IndexChild { size: 1, state: 0 });
            }
            IndexDirStats {
                used,
                missing_state: 2,
                children: std::sync::Arc::new(m),
                ..Default::default()
            }
        }
        // 一个 20,000 条的目录：单条 ≈ (20+64)×1.5 = 126 B → ≈ 2.5 MB。
        let big = snapshot(20_000, 1);
        assert!(index_dir_stats_cost(Path::new("C:/big"), &big) > 2 * 1024 * 1024,
                "20,000 条的目录必须记成 MB 级，否则预算形同虚设");
        let mut cache: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        for i in 0..8u64 {
            cache.insert(PathBuf::from(format!("C:/big{i}")), snapshot(20_000, i + 1));
            trim_index_dir_cache(&mut cache);
            assert!(index_dir_cache_bytes(&cache) <= INDEX_DIR_CACHE_BYTES,
                    "第 {i} 次写入后仍超预算：{}", index_dir_cache_bytes(&cache));
        }
        // 最久未用的先走，最近写入的必须还在。
        assert!(cache.contains_key(Path::new("C:/big7")));
        assert!(!cache.contains_key(Path::new("C:/big0")));
        assert!(cache.len() < 8);

        // 预算装得下**两个**满额大目录：分屏两栏都逛大目录时不能互相挤掉。
        let mut two: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        two.insert(PathBuf::from("C:/b0"), snapshot(20_000, 1));
        two.insert(PathBuf::from("C:/b1"), snapshot(20_000, 2));
        trim_index_dir_cache(&mut two);
        assert_eq!(two.len(), 2, "两个满额目录必须同时留下（分屏场景）");

        // 目录数上限仍然生效。
        let mut many: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        for i in 0..20u64 {
            many.insert(PathBuf::from(format!("C:/small{i}")), snapshot(2, i + 1));
            trim_index_dir_cache(&mut many);
        }
        assert_eq!(many.len(), INDEX_DIR_CACHE_MAX);
        assert!(many.contains_key(Path::new("C:/small19")));

        // 单个超预算的目录不能把自己挤掉（否则列表一条都没有）。
        let mut one: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        one.insert(PathBuf::from("C:/huge"), snapshot(400_000, 1));
        assert!(index_dir_stats_cost(Path::new("C:/huge"), one.get(Path::new("C:/huge")).unwrap())
                > INDEX_DIR_CACHE_BYTES);
        trim_index_dir_cache(&mut one);
        assert_eq!(one.len(), 1, "最后一项必须留下");
    }

    /// 记账口径必须覆盖 `HashMap<String, IndexChild>` 的真实开销，不能只算
    /// 「名字长度 + 一点固定开销」：`String` 头 24 B、值 16 B、桶控制字节与
    /// 装载因子折算都要算进去，否则大目录会被严重低估（预算形同虚设）。
    #[test]
    fn child_cost_accounts_for_string_header_and_load_factor() {
        let name = "a.txt";
        let per_name = name.len().saturating_add(INDEX_CHILD_OVERHEAD);
        let mut m: HashMap<String, IndexChild> = HashMap::new();
        m.insert(name.to_string(), IndexChild { size: 1, state: 0 });
        let stats = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(m),
            ..Default::default()
        };
        let cost = index_dir_stats_cost(Path::new("C:/x"), &stats);
        let expected_min = per_name * INDEX_LOAD_NUM / INDEX_LOAD_DEN;
        assert!(cost >= expected_min,
                "单条子项的记账 {cost} 必须 ≥ 装载因子折算后的 {expected_min}");
        // 名字每多 10 B，记账至少多 10 B（不能因为除整而吞掉增长）。
        let mut m2: HashMap<String, IndexChild> = HashMap::new();
        m2.insert(format!("{name}0123456789"), IndexChild { size: 1, state: 0 });
        let stats2 = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(m2),
            ..Default::default()
        };
        assert!(index_dir_stats_cost(Path::new("C:/x"), &stats2) >= cost + 10);
    }

    /// 分屏用错表（major）：两个标签、两个目录，各栏必须拿到自己那张表。
    ///
    /// 旧实现在 `Draw` 里只放一张「当前活动标签」的表，于是另一栏的行会拿自己
    /// 目录的名字去查对面目录的表 —— 名字撞上就画错位的霓虹条，撞不上就把有
    /// 索引的文件画成「未收录」。
    #[test]
    fn split_view_tabs_get_their_own_directory_tables() {
        fn snap(name: &str, size: u64) -> IndexDirStats {
            let mut m: HashMap<String, IndexChild> = HashMap::new();
            m.insert(name.to_string(), IndexChild { size, state: 0 });
            IndexDirStats {
                missing_state: 2,
                children: std::sync::Arc::new(m),
                ..Default::default()
            }
        }
        let left = Path::new("C:/left");
        let right = Path::new("C:/right");
        let mut cache: HashMap<PathBuf, IndexDirStats> = HashMap::new();
        cache.insert(left.to_path_buf(), snap("报告.docx", 250));
        cache.insert(right.to_path_buf(), snap("音乐.mp3", 900));
        let by_tab = index_pane_stats([(7u64, left), (9u64, right)], &cache);
        assert_eq!(by_tab.len(), 2);
        // 左栏只认自己的表：有「报告.docx」、没有「音乐.mp3」。
        assert_eq!(by_tab[&7].children.get("报告.docx").map(|c| c.size), Some(250));
        assert!(by_tab[&7].children.get("音乐.mp3").is_none(),
                "左栏拿到了右栏目录的表 = 分屏用错表");
        // 右栏反过来。
        assert_eq!(by_tab[&9].children.get("音乐.mp3").map(|c| c.size), Some(900));
        assert!(by_tab[&9].children.get("报告.docx").is_none());

        // 目录欠着表（被淘汰 / 还没取过）：空表 + 未收录，且**共用**同一份空表。
        let by_tab = index_pane_stats(
            [(7u64, left), (9u64, right), (11u64, Path::new("C:/gone"))], &cache);
        assert!(by_tab[&11].children.is_empty());
        assert_eq!(by_tab[&11].missing_state, 2);
        assert!(std::sync::Arc::ptr_eq(&by_tab[&11].children, &empty_index_children()),
                "缺数据的栏位必须共用同一份空表（逐帧零分配）");
        assert_eq!(by_tab[&7].children.len(), 1, "左栏不受第三个标签影响");
    }

    /// 缓存淘汰后必须能补取回来，而且**补取频率有上界**：
    /// 同一目录 400 ms 内最多一次，一次调用只放一个目录出闸。
    #[test]
    fn evicted_directories_are_refetched_at_most_once_per_400ms() {
        let a = PathBuf::from("C:/a");
        let b = PathBuf::from("C:/b");
        let t0 = Instant::now();
        let mut last: HashMap<PathBuf, Instant> = HashMap::new();

        // 第一次：立刻允许（a 被选中），b 被「每帧最多一个」挡住。
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t0), Some(a.clone()));
        assert_eq!(last.len(), 1, "一次调用只能放一个目录出闸");

        // 同一帧再问一次：a 被 400 ms 窗口挡住，于是轮到 b —— 但一帧只调一次。
        let t1 = t0 + Duration::from_millis(16);
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t1), Some(b.clone()));

        // 400 ms 内再来：两个都在窗口里，不发起任何 FFI。
        let t2 = t0 + Duration::from_millis(399);
        assert_eq!(pick_index_dir_retry(&[a.clone(), b.clone()], &mut last, t2), None);
        assert_eq!(last.len(), 2);

        // 过了窗口：老记录被清掉，允许补取。
        let t3 = t0 + Duration::from_millis(400);
        assert_eq!(pick_index_dir_retry(&[a.clone()], &mut last, t3), Some(a.clone()));
        // b 的时间戳（t0+16）到 t3 只过了 384 ms，还在窗口里。
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t3), None);
        let t4 = t0 + Duration::from_millis(416);
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t4), Some(b.clone()));
        let t5 = t4 + Duration::from_millis(100);
        assert_eq!(pick_index_dir_retry(&[b.clone()], &mut last, t5), None);

        // 空候选：什么都不做，也不会 panic。
        assert_eq!(pick_index_dir_retry(&[], &mut last, t5), None);
    }
}

/// 索引页两个「一次性操作」的状态机：清空判定 + 范围追加去重。
///
/// 真机缺陷（点「清空索引」/「添加文件夹」各自把主窗口冻死）的修法都是
/// 「UI 只发起、工作线程完成、每帧非阻塞轮询」，因此这里覆盖的是轮询侧
/// 真正做判断的两个纯函数。
#[cfg(test)]
mod index_ops_tests {
    use super::*;

    /// 清空判定只看「能解析 + entries==0 + 没有扫描在跑」。
    #[test]
    fn clear_verdict_requires_an_empty_and_idle_index() {
        assert!(index_clear_verdict(Some(
            r#"{"state":"idle","entries":0,"running":false,"dirty":true}"#)));
        // 还留着条目：没清干净。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"ready","entries":120000,"running":false}"#)));
        // 扫描又开始跑了：现在的 0 条只是中间态。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"scanning","entries":0,"running":true}"#)));
        // 组件缺失 / JSON 坏了：一律按「没生效」处理，不要给假成功提示。
        assert!(!index_clear_verdict(None));
        assert!(!index_clear_verdict(Some("")));
        assert!(!index_clear_verdict(Some("not json")));
        assert!(!index_clear_verdict(Some(r#"{"state":"idle"}"#)),
                "缺 entries 不能当成空索引");
        // 插件报 busy（本帧拿不到锁）：它根本没回答「有没有条目」，
        // 不能因为 entries 恰好是 0 就报成功。
        assert!(!index_clear_verdict(Some(
            r#"{"state":"busy","entries":0,"running":false}"#)),
            "busy 不是「已清空」");
    }

    /// `state:"busy"` 的帧不覆盖上一帧状态（清空 / 收尾期间不闪烁）。
    #[test]
    fn busy_status_frame_keeps_the_previous_one() {
        let mut status = r#"{"state":"scanning","entries":1200,"running":true}"#.to_owned();
        // busy：一个字都不改，返回值 false（调用方据此不重置计时、不清缓存）。
        assert!(!merge_index_status(&mut status, r#"{"state":"busy","entries":0}"#));
        assert!(status.contains("\"state\":\"scanning\""), "busy 把扫描态抹掉了: {status}");
        assert!(status.contains("\"entries\":1200"), "busy 把条目数抹成 0 了: {status}");
        assert!(index_is_busy(r#"{"state":"busy"}"#));
        assert!(!index_is_busy(r#"{"state":"ready"}"#));
        assert!(!index_is_busy(""), "空串不是 busy");
        // 真有信息才覆盖。
        assert!(merge_index_status(&mut status, r#"{"state":"ready","entries":0}"#));
        assert!(status.contains("\"state\":\"ready\""));
    }

    /// 目录统计 busy：有真数据就完全不动；没数据才给「索引中」占位，
    /// **绝不能**给出「未收录」。
    #[test]
    fn busy_dir_stats_never_turns_a_row_into_unindexed() {
        // 从没取到过：给占位，missing_state = 1（扫光），不是 2（未收录）。
        let ph = busy_placeholder(None).expect("没数据必须给占位");
        assert_eq!(ph.missing_state, 1, "busy 不能画成「未收录」");
        assert!(ph.busy && ph.children.is_empty());

        // 已有真数据：保持原样（返回 None 表示「什么都别写」）。
        let real = IndexDirStats {
            missing_state: 2,
            children: std::sync::Arc::new(HashMap::from([(
                "a.txt".to_owned(), IndexChild { size: 7, state: 0 })] )),
            ..Default::default()
        };
        assert!(busy_placeholder(Some(&real)).is_none(),
                "busy 覆盖了已经取到的真数据 → 霓虹条会闪一下再长回来");

        // 上一次就是占位（连续几帧都忙）：仍然给占位，保持「索引中」。
        let prev = IndexDirStats { missing_state: 1, busy: true, ..Default::default() };
        assert!(busy_placeholder(Some(&prev)).is_some());

        // 解析层再兜一道：busy 的 JSON 解析出来也是「索引中」+ 未 truncated。
        let s = parse_index_dir_stats(
            r#"{"state":"busy","complete":false,"truncated":false,"items":{}}"#);
        assert_eq!(s.missing_state, 1, "busy JSON 被解析成未收录了");
        assert!(!s.truncated);
        assert!(s.children.is_empty());
        // 正常 ready / scanning 的推导不受影响。
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"scanning","complete":false,"items":{}}"#).missing_state, 1);
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"ready","complete":true,"items":{}}"#).missing_state, 2);
        assert_eq!(parse_index_dir_stats(
            r#"{"state":"idle","complete":false,"items":{}}"#).missing_state, 2);
    }

    /// `entries` 解析：坏输入按 0，但不 panic。
    #[test]
    fn entries_parse_is_total() {
        assert_eq!(index_entries(r#"{"entries":42}"#), 42);
        assert_eq!(index_entries(r#"{"entries":0}"#), 0);
        assert_eq!(index_entries("{}"), 0);
        assert_eq!(index_entries(""), 0);
        assert_eq!(index_entries("[1,2,3]"), 0);
        assert_eq!(index_entries(r#"{"entries":"7"}"#), 0, "类型不对不猜");
    }

    /// 选择器结果只应用一次：追加成功后同一条路径再来一次就是 None。
    #[test]
    fn pushing_the_same_root_twice_is_a_no_op() {
        let first = push_root_unique("", r"D:\资料").expect("第一次必须加入");
        assert_eq!(first, r"D:\资料");
        assert_eq!(push_root_unique(&first, r"D:\资料"), None, "重复不再追加");
        // 大小写不同的同一条路径也算重复（Windows 路径不区分大小写）。
        assert_eq!(push_root_unique(&first, r"d:\资料"), None);
        // 空白 / 空串一律忽略。
        assert_eq!(push_root_unique(&first, "   "), None);
        assert_eq!(push_root_unique("", ""), None);
        // 另一条真的新路径才追加，并保留原有顺序。
        let second = push_root_unique(&first, r"E:\素材").expect("新路径应加入");
        assert_eq!(second, r"D:\资料;E:\素材");
    }

    /// 已有 `roots` 里的空项（连续 `;;`）在追加时被规范化掉，不会污染设置。
    #[test]
    fn root_join_normalizes_empty_entries() {
        let next = push_root_unique(r";D:\a;;", r"D:\b").expect("应追加");
        assert_eq!(next, r"D:\a;D:\b");
    }
}

/// 「打开方式浏览 / 自定义背景」两处非阻塞选择器的状态机。
///
/// 这两处以前都是 UI 线程同步 `pick_sync`（`while … sleep(40ms)`，最长 600 s），
/// 真机表现为：主窗口「(未响应)」、被它拉起来的选择器也拿不到焦点、两个窗口
/// 一起僵死、只能强杀。修法是把索引页那套 `pick_async` / `PickJob` 复用过来，
/// 所以这里盯的是最容易复发的几条：
///   1. 进行中重复点击被忽略（不叠加、不重建请求）；
///   2. 两个请求各自独立、互不串；
///   3. 结果只落地一次；
///   4. 取消 / 超时 / 选到不可用的文件都有对应结论与文案；
///   5. 源码层面的护栏：这两个分支里不能再出现同步 `pick_sync`。
#[cfg(test)]
mod ui_pick_tests {
    use super::*;

    /// ① 进行中重复点击被忽略。
    #[test]
    fn second_click_while_waiting_is_ignored() {
        let mut shelf = PickShelf::default();
        assert!(shelf.accepting(PickSlot::OpenWith));
        assert!(shelf.install(PickSlot::OpenWith,
                              crate::filepicker::PickJob::test_pending()));
        assert!(!shelf.accepting(PickSlot::OpenWith), "等待中必须拒绝第二次点击");
        // 第二份会话不能被装上：否则两路结果互相顶掉，前一个句柄被静默丢弃。
        assert!(!shelf.install(PickSlot::OpenWith,
                               crate::filepicker::PickJob::test_ready(Some(vec![]))),
                "占用中不允许覆盖已有会话");
        assert!(shelf.slot(PickSlot::OpenWith).is_some(), "原会话必须还在");
        // 结束后（`take`）立刻恢复可接受。
        assert!(shelf.take(PickSlot::OpenWith).is_some());
        assert!(shelf.accepting(PickSlot::OpenWith));
    }

    /// ② 两路互不串：一路在等不影响另一路，结果各回各家、提示各写各的。
    #[test]
    fn the_two_picks_are_independent() {
        let mut shelf = PickShelf::default();
        assert!(shelf.install(PickSlot::OpenWith,
                              crate::filepicker::PickJob::test_pending()));
        assert!(shelf.accepting(PickSlot::Background), "另一路不受影响");
        let png = PathBuf::from(r"C:\pics\a.png");
        assert!(shelf.install(PickSlot::Background,
                              crate::filepicker::PickJob::test_ready(Some(vec![png.clone()]))));
        let mut bg = shelf.take(PickSlot::Background).expect("背景结果应存在");
        assert_eq!(pick_step(bg.job.try_take(), Duration::ZERO),
                   PickStep::Got(Some(vec![png])));
        assert!(shelf.slot(PickSlot::OpenWith).is_some(), "打开方式仍在等待");
        assert!(shelf.slot(PickSlot::Background).is_none());
        shelf.note(PickSlot::Background, "背景已更新", true);
        assert!(shelf.notice(PickSlot::OpenWith).is_none(), "提示不能串到另一路");
        assert!(shelf.notice(PickSlot::Background).is_some());
    }

    /// ③ 结果只落地一次：槽位取出即清空，句柄本身也只吐一次结果。
    #[test]
    fn result_is_applied_only_once() {
        let mut shelf = PickShelf::default();
        assert!(shelf.install(PickSlot::Background, crate::filepicker::PickJob::test_ready(
            Some(vec![PathBuf::from(r"C:\a.png")]))));
        let mut w = shelf.take(PickSlot::Background).expect("第一次必须取到");
        assert!(shelf.take(PickSlot::Background).is_none(), "槽位取出即清空");
        assert!(w.job.try_take().is_some(), "结果应可取出一次");
        assert!(w.job.try_take().is_none(), "同一份结果不会出第二遍");
        assert!(w.job.finished());
    }

    /// ④ 轮询判定：等待中 / 已有结果 / UI 侧兜底超时。
    #[test]
    fn poll_step_covers_pending_result_and_timeout() {
        assert_eq!(pick_step(None, Duration::ZERO), PickStep::Pending);
        assert_eq!(pick_step(None, UI_PICK_TIMEOUT - Duration::from_millis(1)),
                   PickStep::Pending);
        assert_eq!(pick_step(None, UI_PICK_TIMEOUT), PickStep::Timeout,
                   "到点必须放弃等待，不能让界面永久停在「等待选择…」");
        assert_eq!(pick_step(Some(None), Duration::ZERO), PickStep::Got(None),
                   "取消 / 起不来 / 工作线程没了都归纳为「没有路径」");
        assert_eq!(pick_step(Some(Some(vec![PathBuf::from("x")])), Duration::ZERO),
                   PickStep::Got(Some(vec![PathBuf::from("x")])));
    }

    /// ⑤ 打开方式：只认第一个路径，显示名取文件主名（与原同步实现一致）。
    #[test]
    fn openwith_choice_takes_the_first_path_and_stems_the_name() {
        let (exe, name) = openwith_pick_choice(Some(vec![
            PathBuf::from(r"C:\Tools\My Viewer.exe"),
            PathBuf::from(r"C:\Tools\other.exe")])).expect("第一个必须被采用");
        assert_eq!(exe, PathBuf::from(r"C:\Tools\My Viewer.exe"));
        assert_eq!(name, "My Viewer");
        assert!(openwith_pick_choice(None).is_none(), "取消不产生候选");
        assert!(openwith_pick_choice(Some(vec![])).is_none(), "空结果不产生候选");
    }

    /// ⑥ 背景：只接受「存在且是普通文件」的路径。
    #[test]
    fn background_outcome_requires_an_existing_file() {
        let (p, text, ok) = background_pick_outcome(None);
        assert!(p.is_none() && !ok, "取消不能改动背景");
        assert!(text.contains("已取消"));
        assert!(background_pick_outcome(Some(vec![])).0.is_none());

        let dir = std::env::temp_dir()
            .join(format!("zf-bg-pick-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let img = dir.join("bg.png");
        std::fs::write(&img, b"png").expect("写测试文件");
        let (p, _, ok) = background_pick_outcome(Some(vec![img.clone()]));
        assert_eq!(p.as_deref(), Some(img.as_path()), "真实文件必须落地");
        assert!(ok);

        // 已被移走的路径 / 目录都不能当背景，否则配置里留下死路径、下次启动直接空。
        let (p, text, ok) = background_pick_outcome(Some(vec![dir.join("gone.png")]));
        assert!(p.is_none() && !ok);
        assert!(text.contains("不存在"));
        let (p, _, ok) = background_pick_outcome(Some(vec![dir.clone()]));
        assert!(p.is_none() && !ok, "目录不能当背景");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 取 `Action::<name> => { … }` 这一分支的源码文本（到下一个分支为止）。
    fn action_branch(src: &str, name: &str) -> String {
        let start = src.find(&format!("Action::{name} =>")).expect("分支必须存在");
        let rest = &src[start + 1..];
        let end = rest.find("\n            Action::").unwrap_or(rest.len());
        rest[..end].to_owned()
    }

    /// ⑦ 源码护栏：这两个分支里不能再出现同步 `pick_sync`，必须走非阻塞入口；
    /// 轮询也必须真的挂在每帧的 `update` 上（否则结果永远取不回来）。
    #[test]
    fn the_two_action_branches_no_longer_block_on_the_picker() {
        let src = include_str!("app.rs");
        for name in ["OpenWithBrowse", "PickBackground"] {
            let body = action_branch(src, name);
            assert!(!body.contains("filepicker::pick_sync"),
                    "Action::{name} 不能再同步等选择器（会冻死 UI 线程）");
            assert!(body.contains("start_ui_pick"),
                    "Action::{name} 必须走非阻塞的 start_ui_pick");
        }
        assert!(src.contains("self.poll_ui_picks(ctx);"),
                "poll_ui_picks 必须每帧被调用");
        assert!(src.contains("crate::filepicker::pick_async(None, exts, title, false)"),
                "发起请求必须用非阻塞的 pick_async");
    }
}
