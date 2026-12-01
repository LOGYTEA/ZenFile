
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

/// 从任务栏广播一次性命令到所有已运行的 ZenFile 窗口。
pub fn ipc_broadcast_command(cmd: &str) {
    let root = std::env::temp_dir().join(crate::edition::IPC_DIR);
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for entry in rd.flatten() {
        if !entry.path().is_dir() { continue; }
        let dir = entry.path();
        let name = format!("cmd-{}-{}.cmd", std::process::id(),
                           std::time::SystemTime::now()
                               .duration_since(std::time::UNIX_EPOCH)
                               .unwrap_or_default().as_nanos());
        let _ = std::fs::write(dir.join(name), cmd.as_bytes());
    }
}

fn ipc_collect_commands(pid: u32) -> Vec<String> {
    let dir = ipc_dir(pid);
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new(); };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("cmd") { continue; }
        if let Ok(bytes) = std::fs::read(&p) {
            out.push(String::from_utf8_lossy(&bytes).into_owned());
        }
        let _ = std::fs::remove_file(&p);
    }
    out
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

