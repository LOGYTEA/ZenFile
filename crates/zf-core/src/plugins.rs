//! 插件扩展点契约与宿主侧注册表。
//!
//! 设计原则：宿主只保存「描述符 / 贡献点 / 设置值」，从不持有插件代码。
//! 扩展点是数据驱动的：插件通过 `Contribution` 声明往哪个位置注入什么，
//! 宿主在渲染对应 UI 时按 priority 查询。右键菜单、属性页、主题、背景、
//! 菜单补丁、桌面 Dock 因此共用一套机制，不需要为每类扩展点单独写宿主代码。
//!
//! 运行时代价：描述符常驻，插件本体按需实例化，空闲超时后卸载。
//! 窄 ABI 时代的三个接口（preview / context_menu / command）保留给 WASM lane。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind { Preview, ContextMenu, Command }

#[derive(Clone, Debug)]
pub struct PluginDescriptor {
    pub id: String,
    pub name: String,
    pub kind: PluginKind,
    pub wasm_path: Option<PathBuf>,
    pub memory_limit_bytes: usize,
    pub idle_timeout: Duration,
}

/// 宿主暴露给插件的全部扩展点。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExtensionPoint {
    /// 文件/文件夹/空白处右键菜单追加条目。
    ContextMenu,
    /// 覆盖或追加整个软件 UI 的图层。
    UiOverlay,
    /// 覆盖主题色（accent / surface / text 等语义色）。
    ThemeColor,
    /// 提供或替换窗口背景图。
    BackgroundImage,
    /// 创建系统级桌面整理栏 / Dock 栏（独立置顶窗口）。
    DesktopDock,
    /// 文件操作管线中的自定义步骤。
    FileOperation,
    /// 属性窗口中追加标签页 / 字段。
    PropertyPage,
    /// 修改任意已有菜单的选项集合。
    MenuPatch,
    /// 设置中的插件页追加分组。
    SettingsPage,
    /// 声明「某类页面由本插件接管时，宿主哪些外壳控件应当隐藏」。
    /// 任何插件都可以贡献此扩展点，不局限于内置阅读器。
    HostChrome,
    /// 向宿主现有 UI 注入可见条目（当前支持「+」下拉菜单）。
    UiInject,
    /// 自定义宿主 UI：语义色覆盖 + 按页面隐藏外壳部件。
    UiCustomize,
    /// 为某些扩展名提供内容预览（宿主自己没有解码器的格式，如 Office）。
    PreviewProvider,
    /// 在文件操作命令栏最右侧追加一个按钮。
    CommandBarButton,
}

impl ExtensionPoint {
    pub const ALL: [ExtensionPoint; 14] = [
        ExtensionPoint::ContextMenu, ExtensionPoint::UiOverlay,
        ExtensionPoint::ThemeColor, ExtensionPoint::BackgroundImage,
        ExtensionPoint::DesktopDock, ExtensionPoint::FileOperation,
        ExtensionPoint::PropertyPage, ExtensionPoint::MenuPatch,
        ExtensionPoint::SettingsPage, ExtensionPoint::HostChrome,
        ExtensionPoint::UiInject, ExtensionPoint::UiCustomize,
        ExtensionPoint::PreviewProvider, ExtensionPoint::CommandBarButton,
    ];
    pub fn key(self) -> &'static str {
        use ExtensionPoint::*;
        match self {
            ContextMenu => "context_menu", UiOverlay => "ui_overlay",
            ThemeColor => "theme_color", BackgroundImage => "background_image",
            DesktopDock => "desktop_dock", FileOperation => "file_operation",
            PropertyPage => "property_page", MenuPatch => "menu_patch",
            SettingsPage => "settings_page", HostChrome => "host_chrome",
            UiInject => "ui_inject", UiCustomize => "ui_customize",
            PreviewProvider => "preview_provider",
            CommandBarButton => "command_bar_button",
        }
    }
    pub fn label(self) -> &'static str {
        use ExtensionPoint::*;
        match self {
            ContextMenu => "右键菜单", UiOverlay => "界面图层",
            ThemeColor => "主题色", BackgroundImage => "背景图",
            DesktopDock => "桌面整理栏 / Dock", FileOperation => "文件操作",
            PropertyPage => "属性窗口", MenuPatch => "菜单选项",
            SettingsPage => "设置扩展页", HostChrome => "外壳接管",
            UiInject => "UI 注入", UiCustomize => "UI 自定义",
            PreviewProvider => "预览提供者",
            CommandBarButton => "命令栏按钮",
        }
    }
    pub fn parse_key(s: &str) -> Option<ExtensionPoint> {
        ExtensionPoint::ALL.iter().copied().find(|p| p.key() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKind { Bool, Choice, Path, Text, Number }

impl SettingKind {
    pub fn parse(s: &str) -> SettingKind {
        match s {
            "choice" => SettingKind::Choice, "path" => SettingKind::Path,
            "text" => SettingKind::Text, "number" => SettingKind::Number,
            _ => SettingKind::Bool,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            SettingKind::Bool => "bool", SettingKind::Choice => "choice",
            SettingKind::Path => "path", SettingKind::Text => "text",
            SettingKind::Number => "number",
        }
    }
}

/// 一个可在「设置 > 插件」里编辑的插件配置项。
#[derive(Clone, Debug)]
pub struct PluginSetting {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    pub value: String,
    pub options: Vec<String>,
    pub hint: String,
}

impl PluginSetting {
    pub fn bool_value(&self) -> bool {
        matches!(self.value.as_str(), "1" | "true" | "yes" | "on")
    }
}

/// 插件清单。`builtin && !removable` 表示随产品分发且不可卸载。
#[derive(Clone, Debug)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub builtin: bool,
    pub removable: bool,
    pub enabled: bool,
    pub settings: Vec<PluginSetting>,
}

impl PluginManifest {
    pub fn setting(&self, key: &str) -> Option<&PluginSetting> {
        self.settings.iter().find(|s| s.key == key)
    }
}

/// 一条具体的扩展注入声明。
#[derive(Clone, Debug)]
pub struct Contribution {
    pub plugin_id: String,
    pub point: ExtensionPoint,
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub priority: i32,
    /// 扩展点专属参数（JSON 或简单字符串，由宿主解释）。
    pub payload: String,
}

// ---------------------------------------------------------------------------
// 开放接口：宿主外壳接管 (host_chrome)
//
// 插件在 CONTRIBUTIONS 中声明：
//   {"point":"host_chrome", "id":"reader_chrome",
//    "payload":"{\"page\":\"::{ZENFILE-READER}\",\"hide\":[\"command_bar\",
//               \"status_counts\",\"status_view_controls\"]}"}
// `page` 是虚拟路径前缀（或 "*" 表示所有页面），`hide` 是 ChromePart key。
// 宿主每帧合并所有「已安装 + 已启用 + 贡献开关打开」的规则，命中当前标签
// 路径时隐藏对应控件。第三方插件无需修改宿主代码即可复用。
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChromePart {
    /// 文件操作命令栏（新建 / 复制 / 移动 / 删除 / 重命名 / 排序 …）。
    CommandBar,
    /// 状态栏里的「N 个项目 / 已选中 N 项 / 目录错误」等文件夹计数。
    StatusCounts,
    /// 状态栏里改变文件夹呈现方式的控件（视图切换、缩放滑块）。
    StatusViewControls,
    /// 地址栏 / 面包屑。
    AddressBar,
    /// 文件列表列头。
    Header,
    /// 右侧「详细信息」预览窗格（插件页面不该出现文件属性面板）。
    PreviewPane,
    /// 左侧导航窗格（任务管理器等独立工具页不需要文件夹导航）。
    NavPane,
}

impl ChromePart {
    pub const ALL: [ChromePart; 7] = [
        ChromePart::CommandBar, ChromePart::StatusCounts,
        ChromePart::StatusViewControls, ChromePart::AddressBar,
        ChromePart::Header, ChromePart::PreviewPane, ChromePart::NavPane,
    ];
    pub fn key(self) -> &'static str {
        use ChromePart::*;
        match self {
            CommandBar => "command_bar", StatusCounts => "status_counts",
            StatusViewControls => "status_view_controls",
            AddressBar => "address_bar", Header => "header",
            PreviewPane => "preview_pane", NavPane => "nav_pane",
        }
    }
    pub fn label(self) -> &'static str {
        use ChromePart::*;
        match self {
            CommandBar => "文件操作栏", StatusCounts => "状态栏项目计数",
            StatusViewControls => "状态栏视图控件",
            AddressBar => "地址栏", Header => "列表列头",
            PreviewPane => "详细信息窗格", NavPane => "导航窗格",
        }
    }
    pub fn parse_key(s: &str) -> Option<ChromePart> {
        ChromePart::ALL.iter().copied().find(|p| p.key() == s)
    }
    fn bit(self) -> u8 {
        match self {
            ChromePart::CommandBar => 1,
            ChromePart::StatusCounts => 2,
            ChromePart::StatusViewControls => 4,
            ChromePart::AddressBar => 8,
            ChromePart::Header => 16,
            ChromePart::PreviewPane => 32,
            ChromePart::NavPane => 64,
        }
    }
}

/// 位掩码：合并多个插件的隐藏声明，不依赖 std::collections，可 Copy。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChromeMask(pub u8);

impl ChromeMask {
    pub fn with(mut self, part: ChromePart) -> ChromeMask {
        self.0 |= part.bit(); self
    }
    pub fn union(mut self, other: ChromeMask) -> ChromeMask {
        self.0 |= other.0; self
    }
    pub fn hides(self, part: ChromePart) -> bool { self.0 & part.bit() != 0 }
    pub fn empty(self) -> bool { self.0 == 0 }
}

/// 一条已解析的接管规则。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChromeRule {
    pub plugin_id: String,
    /// 虚拟路径前缀，或 "*"。
    pub page: String,
    pub hide: ChromeMask,
}

/// 解析 host_chrome 贡献的 payload。宽松容错：缺字段、非法 key 都跳过。
pub fn parse_host_chrome(c: &Contribution) -> Option<HostChromeRule> {
    if c.point != ExtensionPoint::HostChrome { return None; }
    let v: serde_json::Value = serde_json::from_str(&c.payload).ok()?;
    let page = v.get("page")?.as_str()?.trim().to_owned();
    if page.is_empty() { return None; }
    let mut mask = ChromeMask::default();
    if let Some(arr) = v.get("hide").and_then(|x| x.as_array()) {
        for item in arr {
            if let Some(p) = item.as_str().and_then(ChromePart::parse_key) {
                mask = mask.with(p);
            }
        }
    }
    if mask.empty() { return None; }
    Some(HostChromeRule { plugin_id: c.plugin_id.clone(), page, hide: mask })
}

/// 合并某条页面路径上的全部有效接管规则。
pub fn chrome_mask_for<'a>(
    rules: impl Iterator<Item = &'a Contribution>, page: &str,
) -> ChromeMask {
    let mut out = ChromeMask::default();
    for c in rules {
        if let Some(r) = parse_host_chrome(c) {
            if r.page == "*" || (!r.page.is_empty() && page.starts_with(&r.page)) {
                out = out.union(r.hide);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 开放接口：UI 注入 (ui_inject)
//
// 插件在 CONTRIBUTIONS 中声明一条 payload：
//   {"menu":"tab_bar","label":"任务管理器","icon":"chart","command":"open:tasks"}
// 宿主在渲染对应菜单时查询该扩展点，把条目放进指定位置。插件不持有宿主
// 句柄，也不能直接构造 Action：`command` 是宿主可识别的命令字符串。
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiInjectItem {
    /// 注入目标："tab_bar" 对应「+」下拉菜单。
    pub menu: String,
    pub label: String,
    /// 图标 key，由宿主映射到单色图标集；未知 key 回退到默认图标。
    pub icon: String,
    /// 宿主命令字符串，例如 "open:tasks" / "open:settings"。
    pub command: String,
}

/// 解析 ui_inject 贡献的 payload。缺字段或空标签直接忽略。
pub fn parse_ui_inject(c: &Contribution) -> Option<UiInjectItem> {
    if c.point != ExtensionPoint::UiInject { return None; }
    let v: serde_json::Value = serde_json::from_str(&c.payload).ok()?;
    let menu = v.get("menu")?.as_str()?.trim().to_owned();
    let label = v.get("label")?.as_str()?.trim().to_owned();
    let command = v.get("command")?.as_str()?.trim().to_owned();
    if menu.is_empty() || label.is_empty() || command.is_empty() { return None; }
    let icon = v.get("icon").and_then(|x| x.as_str()).unwrap_or("").trim().to_owned();
    Some(UiInjectItem { menu, label, icon, command })
}

// ---------------------------------------------------------------------------
// 开放接口：命令栏按钮 (command_bar_button)
//
// payload：{"label":"AI","icon":"spark","command":"ai:toggle"}
// 宿主只识别自己支持的 command；插件不能构造宿主 Action。
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandBarItem {
    pub label: String,
    pub icon: String,
    pub command: String,
}

pub fn parse_command_bar_item(c: &Contribution) -> Option<CommandBarItem> {
    if c.point != ExtensionPoint::CommandBarButton { return None; }
    let v: serde_json::Value = serde_json::from_str(&c.payload).ok()?;
    let label = v.get("label")?.as_str()?.trim().to_owned();
    let command = v.get("command")?.as_str()?.trim().to_owned();
    if label.is_empty() || command.is_empty() { return None; }
    let icon = v.get("icon").and_then(|x| x.as_str()).unwrap_or("spark").trim().to_owned();
    Some(CommandBarItem { label, icon, command })
}

// ---------------------------------------------------------------------------
// 开放接口：UI 自定义 (ui_customize)
//
// payload：{"page":"::{ZENFILE-TASKS}","hide":["command_bar"],
//           "accent":"#7C9CF5","popup":"#24282E"}
// `page` 是虚拟路径前缀或 "*"；`hide` 复用 ChromePart key；语义色必须是
// #RRGGBB。所有字段可选，宿主把多条有效规则合并成一份最终样式。
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiCustomize {
    pub page: String,
    pub accent: Option<String>,
    pub popup: Option<String>,
    pub hide: ChromeMask,
}

fn hex_color(v: &serde_json::Value) -> Option<String> {
    let s = v.as_str()?.trim();
    let rgb = s.strip_prefix('#')?;
    if rgb.len() != 6 || !rgb.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some(format!("#{rgb}"))
}

pub fn parse_ui_customize(c: &Contribution) -> Option<UiCustomize> {
    if c.point != ExtensionPoint::UiCustomize { return None; }
    let v: serde_json::Value = serde_json::from_str(&c.payload).ok()?;
    let page = v.get("page").and_then(|x| x.as_str()).unwrap_or("").trim().to_owned();
    let accent = v.get("accent").and_then(hex_color);
    let popup = v.get("popup").and_then(hex_color);
    let mut hide = ChromeMask::default();
    if let Some(arr) = v.get("hide").and_then(|x| x.as_array()) {
        for item in arr {
            if let Some(p) = item.as_str().and_then(ChromePart::parse_key) {
                hide = hide.with(p);
            }
        }
    }
    if page.is_empty() && accent.is_none() && popup.is_none() && hide.empty() {
        return None;
    }
    Some(UiCustomize { page, accent, popup, hide })
}

/// 合并对当前页面生效的全部自定义规则；后出现的语义色覆盖先出现的。
pub fn ui_customize_for<'a>(
    rules: impl Iterator<Item = &'a Contribution>, page: &str,
) -> UiCustomize {
    let mut out = UiCustomize::default();
    for c in rules {
        if let Some(r) = parse_ui_customize(c) {
            if !r.page.is_empty() && r.page != "*" && !page.starts_with(&r.page) {
                continue;
            }
            out.hide = out.hide.union(r.hide);
            if r.accent.is_some() { out.accent = r.accent; }
            if r.popup.is_some() { out.popup = r.popup; }
        }
    }
    out
}

pub trait PluginHost: Send + Sync {
    fn manifests(&self) -> Vec<PluginManifest>;
    fn contributions(&self, point: ExtensionPoint) -> Vec<Contribution>;
    fn setting(&self, plugin: &str, key: &str) -> Option<String>;
    fn set_setting(&mut self, plugin: &str, key: &str, value: &str);
    fn preview_hint(&self, extension: &str) -> Option<String>;
    fn context_menu_items(&self, extension: &str) -> Vec<String>;
    fn commands(&self) -> Vec<String>;
}

pub struct PluginRegistry {
    descriptors: Vec<PluginDescriptor>,
    last_used: HashMap<String, Instant>,
    pub memory_quota: usize,
    manifests: Vec<PluginManifest>,
    contributions: Vec<Contribution>,
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self {
            descriptors: Vec::new(), last_used: HashMap::new(),
            memory_quota: 64 * 1024 * 1024,
            manifests: Vec::new(), contributions: Vec::new(),
        }
    }
}

impl PluginRegistry {
    pub fn register(&mut self, d: PluginDescriptor) {
        if self.descriptors.iter().any(|x| x.id == d.id) { return; }
        self.last_used.insert(d.id.clone(), Instant::now());
        self.descriptors.push(d);
    }

    pub fn mark_used(&mut self, id: &str) {
        self.last_used.insert(id.to_owned(), Instant::now());
    }

    /// 空闲插件被卸载；wasm Store 随描述符一起 drop。
    pub fn unload_idle(&mut self) -> usize {
        let now = Instant::now();
        let before = self.descriptors.len();
        self.descriptors.retain(|d| {
            let idle = now.duration_since(
                self.last_used.get(&d.id).copied().unwrap_or(now));
            idle < d.idle_timeout
        });
        before - self.descriptors.len()
    }

    pub fn count(&self) -> usize { self.descriptors.len() }
    pub fn descriptors(&self) -> &[PluginDescriptor] { &self.descriptors }
    pub fn all_manifests(&self) -> &[PluginManifest] { &self.manifests }
    pub fn all_contributions(&self) -> &[Contribution] { &self.contributions }
    /// 某个插件自己声明的贡献；设置页按插件展示，未声明的接口不显示开关。
    pub fn contributions_for(&self, plugin_id: &str) -> Vec<&Contribution> {
        self.contributions.iter().filter(|c| c.plugin_id == plugin_id).collect()
    }
    /// 该插件是否声明了某个扩展点（用于决定设置页要不要画这个开关）。
    pub fn declares(&self, plugin_id: &str, point: ExtensionPoint) -> bool {
        self.contributions.iter().any(|c| c.plugin_id == plugin_id && c.point == point)
    }
    /// 插件是否仍安装且启用。卸载只是从清单移除，内置插件可随时恢复。
    pub fn is_installed(&self, id: &str) -> bool {
        self.manifests.iter().any(|m| m.id == id)
    }
    pub fn is_enabled(&self, id: &str) -> bool {
        self.manifests.iter().any(|m| m.id == id && m.enabled)
    }
    pub fn set_enabled(&mut self, id: &str, on: bool) {
        if let Some(m) = self.manifests.iter_mut().find(|m| m.id == id) {
            m.enabled = on;
        }
    }
    /// 返回被移除的清单，供宿主写回「可恢复」列表。
    pub fn uninstall(&mut self, id: &str) -> bool {
        let before = self.manifests.len();
        self.manifests.retain(|m| m.id != id);
        self.contributions.retain(|c| c.plugin_id != id);
        self.manifests.len() != before
    }

    /// 用 DLL 返回的清单替换插件视图；用户设置值随后由
    /// `apply_saved_settings` 覆盖。
    pub fn load_manifests(&mut self, list: Vec<PluginManifest>,
                          contributions: Vec<Contribution>) {
        self.manifests = list;
        self.contributions = contributions;
    }

    pub fn apply_saved_settings(&mut self, saved: &HashMap<String, String>) {
        for (composite, value) in saved {
            // 贡献点开关使用保留前缀，避免与插件自己的设置键冲突。
            if let Some(rest) = composite.strip_prefix("__contrib/") {
                if let Some((plugin, id)) = rest.split_once('/') {
                    self.set_contribution(plugin, id, value == "1" || value == "true");
                }
                continue;
            }
            let Some((id, key)) = composite.split_once('/') else { continue };
            self.set_setting_value(id, key, value);
        }
    }

    /// 固有方法（与 `PluginHost::set_setting` 同义），让宿主无需导入 trait。
    pub fn set_setting_value(&mut self, plugin: &str, key: &str, value: &str) {
        if let Some(m) = self.manifests.iter_mut().find(|m| m.id == plugin) {
            if let Some(s) = m.settings.iter_mut().find(|s| s.key == key) {
                s.value = value.to_owned();
            }
        }
    }

    pub fn set_contribution(&mut self, plugin: &str, id: &str, enabled: bool) {
        if let Some(c) = self.contributions.iter_mut()
            .find(|c| c.plugin_id == plugin && c.id == id) {
            c.enabled = enabled;
        }
    }

    pub fn saved_settings(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for m in &self.manifests {
            for s in &m.settings {
                out.insert(format!("{}/{}", m.id, s.key), s.value.clone());
            }
        }
        for c in &self.contributions {
            out.insert(format!("__contrib/{}/{}", c.plugin_id, c.id),
                       if c.enabled { "1".to_owned() } else { "0".to_owned() });
        }
        out
    }

    /// 某个扩展点的有效贡献（过滤禁用插件），按 priority 升序。
    pub fn active_contributions(&self, point: ExtensionPoint) -> Vec<&Contribution> {
        let mut v: Vec<&Contribution> = self.contributions.iter().filter(|c| {
            c.point == point && c.enabled
                && self.manifests.iter()
                    .find(|m| m.id == c.plugin_id)
                    .map(|m| m.enabled)
                    .unwrap_or(false)
        }).collect();
        v.sort_by_key(|c| c.priority);
        v
    }
}

impl PluginHost for PluginRegistry {
    fn manifests(&self) -> Vec<PluginManifest> { self.manifests.clone() }
    fn contributions(&self, point: ExtensionPoint) -> Vec<Contribution> {
        self.active_contributions(point).into_iter().cloned().collect()
    }
    fn setting(&self, plugin: &str, key: &str) -> Option<String> {
        self.manifests.iter().find(|m| m.id == plugin)?
            .setting(key).map(|s| s.value.clone())
    }
    fn set_setting(&mut self, plugin: &str, key: &str, value: &str) {
        if let Some(m) = self.manifests.iter_mut().find(|m| m.id == plugin) {
            if let Some(s) = m.settings.iter_mut().find(|s| s.key == key) {
                s.value = value.to_owned();
            }
        }
    }
    fn preview_hint(&self, _extension: &str) -> Option<String> { None }
    fn context_menu_items(&self, _extension: &str) -> Vec<String> { Vec::new() }
    fn commands(&self) -> Vec<String> { Vec::new() }
}

// ---------------------------------------------------------------------------
// 插件市场目录（未安装插件）
// ---------------------------------------------------------------------------

/// 市场里的一条插件目录信息。当前是随发行包提供的只读预览目录；
/// 在线仓库就绪后，只需把 `marketplace()` 换成远端拉取结果，UI 层
/// 依赖的字段保持不变，不需要改动任何渲染代码。
#[derive(Clone, Copy, Debug)]
pub struct MarketPlugin {
    pub id: &'static str,
    pub name: &'static str,
    pub publisher: &'static str,
    pub version: &'static str,
    pub category: &'static str,
    pub summary: &'static str,
    pub tags: &'static [&'static str],
    pub downloads: &'static str,
    pub rating: f32,
    /// 卡片图标底色，避免在 core 层引入颜色类型。
    pub tint: (u8, u8, u8),
    /// 图标名，由宿主映射到单色图标集。
    pub icon: &'static str,
}

/// 轮播宣传位。与目录分开定义，便于编辑精选 / 活动运营独立调整。
#[derive(Clone, Copy, Debug)]
pub struct FeaturedSlide {
    pub plugin_id: &'static str,
    pub eyebrow: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub badge: &'static str,
    pub tint: (u8, u8, u8),
}

pub static MARKETPLACE: &[MarketPlugin] = &[
    MarketPlugin {
        id: "zenfile.quicklook", name: "空格速览", publisher: "ZenFile 团队",
        version: "1.2.0", category: "预览", icon: "eye",
        summary: "选中文件按空格即时预览文档、图片、音视频与代码，无需打开关联程序。",
        tags: &["预览", "效率", "官方"], downloads: "128.4k", rating: 4.9,
        tint: (0x4A, 0x86, 0xE8),
    },
    MarketPlugin {
        id: "zenfile.git", name: "Git 状态", publisher: "ZenFile 团队",
        version: "2.0.1", category: "开发", icon: "tag",
        summary: "在文件与文件夹上叠加分支、修改、未跟踪状态角标，并支持提交与差异比较。",
        tags: &["Git", "开发", "角标"], downloads: "96.2k", rating: 4.8,
        tint: (0xE8, 0x7A, 0x4A),
    },
    MarketPlugin {
        id: "zenfile.terminal", name: "集成终端", publisher: "DevTools Lab",
        version: "1.4.3", category: "开发", icon: "text",
        summary: "在当前目录一键打开 PowerShell / WSL，路径随标签自动同步。",
        tags: &["终端", "开发"], downloads: "74.8k", rating: 4.7,
        tint: (0x3E, 0xB4, 0x8A),
    },
    MarketPlugin {
        id: "zenfile.duplicates", name: "重复文件清理", publisher: "CleanSoft",
        version: "3.1.0", category: "效率", icon: "copy",
        summary: "按内容哈希扫描重复文件，提供并排预览与安全回收站删除。",
        tags: &["清理", "效率", "哈希"], downloads: "61.5k", rating: 4.6,
        tint: (0x9B, 0x6C, 0xE8),
    },
    MarketPlugin {
        id: "zenfile.bulkrename", name: "批量重命名", publisher: "ZenFile 团队",
        version: "2.2.4", category: "效率", icon: "rename",
        summary: "正则、序号、日期与元数据规则实时预览，支持一键撤销整批操作。",
        tags: &["重命名", "效率", "官方"], downloads: "88.1k", rating: 4.9,
        tint: (0xE0, 0xA8, 0x3C),
    },
    MarketPlugin {
        id: "zenfile.cloud", name: "云盘挂载", publisher: "CloudBridge",
        version: "0.9.2", category: "云存储", icon: "hard_drive",
        summary: "把对象存储挂载成导航窗格里的普通磁盘，按需下载与离线占位。",
        tags: &["云盘", "S3", "WebDAV"], downloads: "42.7k", rating: 4.4,
        tint: (0x3C, 0xA8, 0xD8),
    },
    MarketPlugin {
        id: "zenfile.theme.neon", name: "霓虹主题包", publisher: "Pixel Forge",
        version: "1.0.6", category: "主题", icon: "color",
        summary: "六套低饱和强调色与配套图标，支持跟随系统昼夜自动切换。",
        tags: &["主题", "配色", "图标"], downloads: "53.9k", rating: 4.8,
        tint: (0xE0, 0x5C, 0x92),
    },
    MarketPlugin {
        id: "zenfile.hashcheck", name: "校验与签名", publisher: "SecTools",
        version: "1.1.0", category: "系统", icon: "shield",
        summary: "右键计算 MD5 / SHA-256 / BLAKE3，校验清单并验证数字签名。",
        tags: &["安全", "哈希", "系统"], downloads: "37.3k", rating: 4.5,
        tint: (0x5C, 0x84, 0xC4),
    },
    MarketPlugin {
        id: "zenfile.tags", name: "彩色标签", publisher: "ZenFile 团队",
        version: "1.3.2", category: "效率", icon: "pin",
        summary: "给文件打彩色标签并按标签聚合，兼容资源管理器的标记搜索。",
        tags: &["标签", "整理", "官方"], downloads: "69.4k", rating: 4.7,
        tint: (0xD0, 0x74, 0x5C),
    },
    MarketPlugin {
        id: "zenfile.sftp", name: "SFTP 浏览器", publisher: "NetKit",
        version: "2.4.0", category: "云存储", icon: "link",
        summary: "在标签页里浏览远程主机，支持密钥认证、断点续传与双栏同步。",
        tags: &["SSH", "SFTP", "远程"], downloads: "31.6k", rating: 4.3,
        tint: (0x4C, 0x9C, 0xB0),
    },
];

pub static FEATURED: &[FeaturedSlide] = &[
    FeaturedSlide {
        plugin_id: "zenfile.quicklook", eyebrow: "编辑精选",
        title: "空格速览 · 让预览快过打开",
        subtitle: "文档、图片、音视频与代码，选中即看，零等待",
        badge: "本周热门 No.1", tint: (0x2C, 0x5C, 0x9E),
    },
    FeaturedSlide {
        plugin_id: "zenfile.git", eyebrow: "开发者必备",
        title: "把仓库状态带进文件列表",
        subtitle: "分支、改动与未跟踪角标，提交和差异随手可达",
        badge: "10 万+ 安装", tint: (0x8A, 0x4A, 0x2C),
    },
    FeaturedSlide {
        plugin_id: "zenfile.theme.neon", eyebrow: "新品上架",
        title: "六套主题，一键换装",
        subtitle: "低饱和强调色与配套图标，跟随系统昼夜切换",
        badge: "限时推荐", tint: (0x7A, 0x32, 0x5C),
    },
    FeaturedSlide {
        plugin_id: "zenfile.bulkrename", eyebrow: "效率之星",
        title: "批量重命名，实时预览再落盘",
        subtitle: "正则、序号、日期与元数据规则，整批可撤销",
        badge: "4.9 分好评", tint: (0x8A, 0x66, 0x24),
    },
];

pub fn marketplace() -> &'static [MarketPlugin] { MARKETPLACE }
pub fn featured() -> &'static [FeaturedSlide] { FEATURED }

/// 市场筛选用的分类，顺序即展示顺序。
pub fn market_categories() -> &'static [&'static str] {
    &["全部", "效率", "开发", "预览", "主题", "云存储", "系统"]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> PluginManifest {
        PluginManifest {
            id: "zenfile.archive".into(), name: "压缩包".into(),
            version: "1.0".into(), description: "内置".into(),
            builtin: true, removable: false, enabled: true,
            settings: vec![PluginSetting {
                key: "delete_after_extract".into(), label: "解压后删除".into(),
                kind: SettingKind::Bool, value: "0".into(),
                options: vec![], hint: String::new(),
            }],
        }
    }

    #[test]
    fn settings_round_trip() {
        let mut r = PluginRegistry::default();
        r.load_manifests(vec![m()], vec![]);
        assert_eq!(r.setting("zenfile.archive", "delete_after_extract").as_deref(), Some("0"));
        let mut saved = r.saved_settings();
        saved.insert("zenfile.archive/delete_after_extract".into(), "1".into());
        let mut r2 = PluginRegistry::default();
        r2.load_manifests(vec![m()], vec![]);
        r2.apply_saved_settings(&saved);
        assert_eq!(r2.setting("zenfile.archive", "delete_after_extract").as_deref(), Some("1"));
    }

    #[test]
    fn disabled_plugin_hides_contributions() {
        let mut r = PluginRegistry::default();
        let mut man = m();
        man.enabled = false;
        r.load_manifests(vec![man], vec![Contribution {
            plugin_id: "zenfile.archive".into(), point: ExtensionPoint::ContextMenu,
            id: "extract".into(), label: "解压".into(), enabled: true,
            priority: 0, payload: String::new(),
        }]);
        assert!(r.active_contributions(ExtensionPoint::ContextMenu).is_empty());
    }

    #[test]
    fn contribution_switches_round_trip_and_are_per_plugin() {
        let c = Contribution {
            plugin_id: "zenfile.reader".into(), point: ExtensionPoint::HostChrome,
            id: "reader_chrome".into(), label: "外壳接管".into(), enabled: true,
            priority: 10, payload: String::new(),
        };
        let mut r = PluginRegistry::default();
        r.load_manifests(vec![m()], vec![c]);
        assert_eq!(r.contributions_for("zenfile.reader").len(), 1);
        assert!(r.contributions_for("zenfile.archive").is_empty());
        r.set_contribution("zenfile.reader", "reader_chrome", false);
        let saved = r.saved_settings();
        assert_eq!(saved.get("__contrib/zenfile.reader/reader_chrome").map(String::as_str),
                   Some("0"));
        let mut r2 = PluginRegistry::default();
        r2.load_manifests(vec![m()], vec![Contribution {
            plugin_id: "zenfile.reader".into(), point: ExtensionPoint::HostChrome,
            id: "reader_chrome".into(), label: "外壳接管".into(), enabled: true,
            priority: 10, payload: String::new(),
        }]);
        r2.apply_saved_settings(&saved);
        assert!(!r2.contributions_for("zenfile.reader")[0].enabled,
                "用户关闭的贡献重启后必须保持关闭");
    }

    #[test]
    fn every_extension_point_has_a_stable_key() {
        let mut keys = std::collections::HashSet::new();
        for p in ExtensionPoint::ALL {
            assert!(keys.insert(p.key()), "重复 key: {}", p.key());
            assert_eq!(ExtensionPoint::parse_key(p.key()), Some(p));
        }
    }

    fn chrome_contrib(plugin: &str, payload: &str, enabled: bool) -> Contribution {
        Contribution {
            plugin_id: plugin.into(), point: ExtensionPoint::HostChrome,
            id: "rule".into(), label: "外壳接管".into(), enabled,
            priority: 10, payload: payload.into(),
        }
    }

    #[test]
    fn chrome_rules_are_data_driven_and_prefix_matched() {
        let reader = chrome_contrib("zenfile.reader",
            r#"{"page":"::{ZENFILE-READER}","hide":["command_bar","status_counts","status_view_controls"]}"#,
            true);
        let third_party = chrome_contrib("vendor.gallery",
            r#"{"page":"::{ZENFILE-GALLERY}","hide":["header","address_bar"]}"#,
            true);
        let list = [reader, third_party];
        let all: Vec<&Contribution> = list.iter().collect();
        let m = chrome_mask_for(all.into_iter(), "::{ZENFILE-READER}:C:/a.md");
        assert!(m.hides(ChromePart::CommandBar));
        assert!(m.hides(ChromePart::StatusCounts));
        assert!(m.hides(ChromePart::StatusViewControls));
        assert!(!m.hides(ChromePart::Header));
        let m2 = chrome_mask_for(
            list.iter().filter(|c| c.plugin_id == "vendor.gallery"),
            "::{ZENFILE-GALLERY}:x");
        assert!(m2.hides(ChromePart::Header) && m2.hides(ChromePart::AddressBar));
        assert!(!m2.hides(ChromePart::CommandBar));
    }

    #[test]
    fn preview_pane_takeover_key_is_exposed() {
        assert_eq!(ChromePart::PreviewPane.key(), "preview_pane");
        assert_eq!(ChromePart::parse_key("preview_pane"), Some(ChromePart::PreviewPane));
        let mut m = ChromeMask::default().with(ChromePart::PreviewPane);
        assert!(m.hides(ChromePart::PreviewPane));
        assert!(!m.hides(ChromePart::CommandBar));
        m = m.union(ChromeMask::default().with(ChromePart::CommandBar));
        assert!(m.hides(ChromePart::CommandBar));
    }

    #[test]
    fn wildcard_chrome_rule_applies_to_every_page() {
        let c = chrome_contrib("vendor.focus",
            r#"{"page":"*","hide":["command_bar"]}"#, true);
        let m = chrome_mask_for(std::iter::once(&c), "D:/photos");
        assert!(m.hides(ChromePart::CommandBar));
    }

    #[test]
    fn malformed_chrome_payload_is_ignored() {
        let c = chrome_contrib("vendor.bad", "not-json", true);
        assert!(parse_host_chrome(&c).is_none());
        let c2 = chrome_contrib("vendor.bad", r#"{"page":"*","hide":[]}"#, true);
        assert!(parse_host_chrome(&c2).is_none());
    }

    fn ui_contrib(point: ExtensionPoint, payload: &str) -> Contribution {
        Contribution {
            plugin_id: "zenfile.tasks".into(), point,
            id: "ui".into(), label: "UI".into(), enabled: true,
            priority: 20, payload: payload.into(),
        }
    }

    #[test]
    fn ui_inject_payload_is_parsed_and_validated() {
        let c = ui_contrib(ExtensionPoint::UiInject,
            r#"{"menu":"tab_bar","label":"任务管理器","icon":"chart","command":"open:tasks"}"#);
        let item = parse_ui_inject(&c).unwrap();
        assert_eq!(item.menu, "tab_bar");
        assert_eq!(item.command, "open:tasks");
        let bad = ui_contrib(ExtensionPoint::UiInject, r#"{"menu":"tab_bar","label":""}"#);
        assert!(parse_ui_inject(&bad).is_none());
    }

    #[test]
    fn ui_customize_merges_by_page_and_ignores_bad_colors() {
        let global = ui_contrib(ExtensionPoint::UiCustomize,
            r##"{"page":"*","accent":"#7C9CF5"}"##);
        let tasks = ui_contrib(ExtensionPoint::UiCustomize,
            r##"{"page":"::{ZENFILE-TASKS}","hide":["command_bar"],"popup":"#24282E"}"##);
        let other = ui_contrib(ExtensionPoint::UiCustomize,
            r##"{"page":"D:/","accent":"#FF0000"}"##);
        let all = [global, tasks, other];
        let m = ui_customize_for(all.iter(), "::{ZENFILE-TASKS}");
        assert_eq!(m.accent.as_deref(), Some("#7C9CF5"));
        assert_eq!(m.popup.as_deref(), Some("#24282E"));
        assert!(m.hide.hides(ChromePart::CommandBar));
        let m2 = ui_customize_for(all.iter(), "D:/photos");
        assert_eq!(m2.accent.as_deref(), Some("#FF0000"));
        assert!(!m2.hide.hides(ChromePart::CommandBar));
        let bad = ui_contrib(ExtensionPoint::UiCustomize, r#"{"accent":"red"}"#);
        assert!(parse_ui_customize(&bad).is_none());
    }
}

#[cfg(test)]
mod market_tests {
    use super::*;

    #[test]
    fn market_directory_is_consistent() {
        let mut ids = std::collections::HashSet::new();
        for m in marketplace() {
            assert!(ids.insert(m.id), "重复的插件 ID: {}", m.id);
            assert!(!m.name.is_empty() && !m.summary.is_empty());
            assert!(m.rating > 0.0 && m.rating <= 5.0);
            assert!(market_categories().contains(&m.category),
                    "{} 的分类 {} 不在筛选列表里", m.id, m.category);
        }
        assert!(marketplace().len() >= 8);
    }

    #[test]
    fn featured_slides_point_at_listed_plugins() {
        assert!(!featured().is_empty());
        for s in featured() {
            assert!(marketplace().iter().any(|m| m.id == s.plugin_id),
                    "轮播 {} 引用了不存在的插件", s.plugin_id);
            assert!(!s.title.is_empty() && !s.subtitle.is_empty());
        }
    }
}
