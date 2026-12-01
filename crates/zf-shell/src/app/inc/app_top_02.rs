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

